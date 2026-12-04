//! Bounded Git subprocess runner with timeout, progress parsing, and safe environment.

use std::io::{Read, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::model::{GitError, GitProgress, RepoHost, Result};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(300);

/// How often the wait loops check for child exit and timeout expiry.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Windows `CREATE_NO_WINDOW` process creation flag: no console window ever flashes.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Argument substrings that make an argument secret, and must not reach error messages.
const SENSITIVE_ARG_MARKERS: &[&str] = &["extraheader", "authorization", "credential", "token"];

#[derive(Clone, Debug)]
pub struct GitOutput {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub exit_code: i32,
}

impl GitOutput {
    pub fn stdout_str(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.stdout)
    }
}

/// Run a git command in `repo_path` with `timeout`, failing on non-zero exit.
pub fn run_git(repo_path: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput> {
    let output = run_git_allow_fail(repo_path, args, timeout)?;
    if output.exit_code != 0 {
        return Err(classify_failure(args, &output));
    }
    Ok(output)
}

/// Run a git command allowing non-zero exit codes (returns `GitOutput` directly).
pub fn run_git_allow_fail(repo_path: &Path, args: &[&str], timeout: Duration) -> Result<GitOutput> {
    exec_git(repo_path, args, None, &[], timeout)
}

/// Run a git command piping `stdin_bytes` to stdin and optional extra env vars.
pub fn run_git_with_stdin_env(
    repo_path: &Path,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<GitOutput> {
    let output = exec_git(repo_path, args, stdin_bytes, extra_env, timeout)?;
    if output.exit_code != 0 {
        return Err(GitError::CommandFailed {
            args: arg_list(args),
            code: output.exit_code,
            stderr: output.stderr,
        });
    }
    Ok(output)
}

/// Run a network git command streaming stderr progress lines to `on_progress`.
pub fn run_git_with_progress(
    repo_path: Option<&Path>,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
    mut on_progress: impl FnMut(GitProgress),
) -> Result<GitOutput> {
    let mut cmd = git_command(args, extra_env);
    if let Some(repo_path) = repo_path {
        cmd.current_dir(repo_path);
    }
    let mut child = cmd.spawn()?;

    let stdout = child.stdout.take().map(spawn_reader);
    let (progress_tx, progress_rx) = mpsc::channel();
    let stderr = child
        .stderr
        .take()
        .map(|pipe| spawn_progress_reader(pipe, progress_tx));

    let status = wait_with_progress(&mut child, timeout, args, &progress_rx, &mut on_progress)?;

    let stdout = match stdout {
        Some(handle) => join_thread(handle)?,
        None => Vec::new(),
    };
    let stderr = match stderr {
        Some(handle) => join_thread(handle)?,
        None => String::new(),
    };
    // Progress lines queued while the child exited still belong to this operation.
    for progress in progress_rx.try_iter() {
        on_progress(progress);
    }

    let output = GitOutput {
        stdout,
        stderr,
        exit_code: status.code().unwrap_or(-1),
    };
    if output.exit_code != 0 {
        return Err(classify_failure(args, &output));
    }
    Ok(output)
}

/// Parse a Git stderr progress line (e.g. "Receiving objects:  45% (12/27)") into fraction 0..=1.
pub fn parse_git_progress_line(line: &str) -> Option<(String, Option<f32>)> {
    let line = line.trim();
    let line = line.strip_prefix("remote: ").unwrap_or(line).trim();
    let (title, detail) = line.split_once(':')?;
    let title = title.trim();
    let detail = detail.trim();
    if title.is_empty() {
        return None;
    }
    if let Some(fraction) = parse_percentage(detail) {
        return Some((title.to_string(), Some(fraction)));
    }
    // Counts without a percentage (e.g. "Enumerating objects: 42") are indeterminate.
    if detail.starts_with(|c: char| c.is_ascii_digit()) {
        return Some((line.to_string(), None));
    }
    None
}

/// Read a single git config value (repo or global).
pub fn get_config(repo_path: Option<&Path>, key: &str) -> Option<String> {
    let mut args = vec!["config"];
    if repo_path.is_none() {
        args.push("--global");
    }
    args.push("--get");
    args.push(key);

    let dir = repo_path.unwrap_or(Path::new("."));
    let output = run_git_allow_fail(dir, &args, DEFAULT_TIMEOUT).ok()?;
    if output.exit_code != 0 {
        return None;
    }
    Some(output.stdout_str().trim().to_string())
}

/// Set a single git config value (repo or global).
pub fn set_config(repo_path: Option<&Path>, key: &str, value: &str) -> Result<()> {
    let mut args = vec!["config"];
    if repo_path.is_none() {
        args.push("--global");
    }
    args.push(key);
    args.push(value);

    let dir = repo_path.unwrap_or(Path::new("."));
    run_git(dir, &args, DEFAULT_TIMEOUT)?;
    Ok(())
}

/// Resolve the git common directory / .git path for a working tree (supports worktrees).
pub fn resolve_git_dir(repo_path: &Path) -> Result<std::path::PathBuf> {
    let output = run_git(repo_path, &["rev-parse", "--git-dir"], DEFAULT_TIMEOUT)?;
    let dir = output.stdout_str();
    let dir = dir.trim();
    if dir.is_empty() {
        return Err(GitError::NotARepository(repo_path.to_path_buf()));
    }
    let path = Path::new(dir);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(repo_path.join(path))
    }
}

/// Resolve repository root (show-toplevel) from any directory inside a repo.
pub fn resolve_toplevel(path: &Path) -> Result<std::path::PathBuf> {
    if !path.exists() {
        return Err(GitError::MissingRepository(path.to_path_buf()));
    }
    let output = run_git_allow_fail(path, &["rev-parse", "--show-toplevel"], DEFAULT_TIMEOUT)?;
    let toplevel = output.stdout_str();
    let toplevel = toplevel.trim();
    if output.exit_code != 0 || toplevel.is_empty() {
        return Err(GitError::NotARepository(path.to_path_buf()));
    }
    Ok(std::path::PathBuf::from(toplevel))
}

/// Parse owner/repo from a GitHub HTTPS or SSH remote URL.
pub fn parse_github_remote(url: &str) -> crate::model::RepoHost {
    let Some((host, path)) = split_remote_url(url.trim()) else {
        return RepoHost::Other;
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let (Some(owner), Some(name), None) = (segments.next(), segments.next(), segments.next())
    else {
        return RepoHost::Other;
    };
    let enterprise_host = if host.eq_ignore_ascii_case("github.com") {
        None
    } else {
        Some(host.to_string())
    };
    RepoHost::GitHub {
        owner: owner.to_string(),
        name: name.to_string(),
        enterprise_host,
    }
}

/// Build a `git` command with the safe environment and UTF-8-preserving quoting.
fn git_command(args: &[&str], extra_env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.arg("-c").arg("core.quotepath=false");
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("LC_ALL", "C");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd
}

/// Spawn `git`, drain stdout and stderr on separate threads, and enforce `timeout`.
fn exec_git(
    repo_path: &Path,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<GitOutput> {
    let mut cmd = git_command(args, extra_env);
    cmd.current_dir(repo_path);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;

    let stdout = child.stdout.take().map(spawn_reader);
    let stderr = child.stderr.take().map(spawn_reader);
    let stdin = match (stdin_bytes, child.stdin.take()) {
        (Some(bytes), Some(pipe)) => Some(spawn_writer(pipe, bytes.to_vec())),
        _ => None,
    };

    let status = wait_for_child(&mut child, timeout, args)?;

    let stdout = match stdout {
        Some(handle) => join_thread(handle)?,
        None => Vec::new(),
    };
    let stderr = match stderr {
        Some(handle) => join_thread(handle)?,
        None => Vec::new(),
    };
    if let Some(handle) = stdin {
        join_thread(handle)?;
    }

    Ok(GitOutput {
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code: status.code().unwrap_or(-1),
    })
}

/// Poll until the child exits, killing and reaping it once `timeout` elapses.
fn wait_for_child(child: &mut Child, timeout: Duration, args: &[&str]) -> Result<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            child.kill()?;
            child.wait()?;
            return Err(GitError::Timeout {
                cmd: command_label(args),
                secs: timeout.as_secs(),
            });
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Poll until the child exits while forwarding queued progress updates to `on_progress`.
fn wait_with_progress(
    child: &mut Child,
    timeout: Duration,
    args: &[&str],
    progress: &mpsc::Receiver<GitProgress>,
    on_progress: &mut impl FnMut(GitProgress),
) -> Result<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            child.kill()?;
            child.wait()?;
            return Err(GitError::Timeout {
                cmd: command_label(args),
                secs: timeout.as_secs(),
            });
        }
        match progress.recv_timeout(POLL_INTERVAL) {
            Ok(event) => on_progress(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(POLL_INTERVAL),
        }
    }
}

/// Read a child pipe to EOF on its own thread so large output cannot fill the OS pipe buffer.
fn spawn_reader<R: Read + Send + 'static>(mut pipe: R) -> JoinHandle<std::io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut output = Vec::new();
        pipe.read_to_end(&mut output)?;
        Ok(output)
    })
}

/// Feed stdin from its own thread so a large patch cannot deadlock against stdout and stderr.
fn spawn_writer(mut pipe: ChildStdin, bytes: Vec<u8>) -> JoinHandle<std::io::Result<()>> {
    thread::spawn(
        move || match pipe.write_all(&bytes).and_then(|()| pipe.flush()) {
            // The child may exit before reading all of stdin; its exit status is the real result.
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        },
    )
}

/// Read stderr in real time, forwarding parsed progress and collecting the full text.
fn spawn_progress_reader<R: Read + Send + 'static>(
    mut pipe: R,
    progress: mpsc::Sender<GitProgress>,
) -> JoinHandle<std::io::Result<String>> {
    thread::spawn(move || {
        let mut stderr = String::new();
        let mut line = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let read = pipe.read(&mut buf)?;
            if read == 0 {
                break;
            }
            for &byte in &buf[..read] {
                if byte == b'\r' || byte == b'\n' {
                    if !flush_stderr_line(&mut line, &mut stderr, &progress) {
                        return Ok(stderr);
                    }
                } else {
                    line.push(byte);
                }
            }
        }
        flush_stderr_line(&mut line, &mut stderr, &progress);
        Ok(stderr)
    })
}

/// Emit one completed stderr line and append it to the collected text.
/// Returns false once the progress receiver is gone.
fn flush_stderr_line(
    line: &mut Vec<u8>,
    stderr: &mut String,
    progress: &mpsc::Sender<GitProgress>,
) -> bool {
    if line.is_empty() {
        return true;
    }
    let text = String::from_utf8_lossy(line);
    let text = text.trim_end();
    if !text.is_empty() {
        if let Some(event) = progress_from_line(text)
            && progress.send(event).is_err()
        {
            return false;
        }
        stderr.push_str(text);
        stderr.push('\n');
    }
    line.clear();
    true
}

/// Build a progress update from one stderr line.
fn progress_from_line(line: &str) -> Option<GitProgress> {
    let (title, fraction) = parse_git_progress_line(line)?;
    Some(GitProgress {
        title,
        description: line.to_string(),
        fraction,
    })
}

/// Join a reader or writer thread, reporting a panic as an I/O error.
fn join_thread<T>(handle: JoinHandle<std::io::Result<T>>) -> Result<T> {
    match handle.join() {
        Ok(result) => Ok(result?),
        Err(_) => Err(std::io::Error::other("git subprocess thread panicked").into()),
    }
}

/// Map a failed command to a specific error, falling back to `CommandFailed`.
fn classify_failure(args: &[&str], output: &GitOutput) -> GitError {
    let lower = output.stderr.to_lowercase();
    let rejected = lower.contains("non-fast-forward")
        || lower.contains("fetch first")
        || lower.contains("rejected");
    if rejected {
        return GitError::PushRejectedNeedsPull {
            stderr: output.stderr.clone(),
        };
    }
    if lower.contains("authentication failed") || lower.contains("could not read username") {
        return GitError::AuthRequired {
            host: auth_host(&output.stderr),
        };
    }
    GitError::CommandFailed {
        args: arg_list(args),
        code: output.exit_code,
        stderr: output.stderr.clone(),
    }
}

/// Host named in a Git authentication error, for `GitError::AuthRequired`.
fn auth_host(stderr: &str) -> String {
    let remainder = ["https://", "http://", "ssh://", "git@"]
        .iter()
        .find_map(|marker| stderr.split_once(*marker).map(|(_, rest)| rest));
    let Some(remainder) = remainder else {
        return "remote".to_string();
    };
    let authority = remainder
        .split(['/', '\'', ':'])
        .next()
        .unwrap_or(remainder);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        "remote".to_string()
    } else {
        host.to_string()
    }
}

/// Percentage at the start of a progress detail such as `72% (144/200)` as a fraction.
fn parse_percentage(detail: &str) -> Option<f32> {
    let before = detail.split_once('%')?.0.trim_end();
    let number_start = before
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
        .map_or(0, |(index, c)| index + c.len_utf8());
    let percent: f32 = before[number_start..].parse().ok()?;
    Some(percent / 100.0)
}

/// Split a remote URL into host and path, supporting `https://`, `ssh://` and scp-like forms.
fn split_remote_url(url: &str) -> Option<(&str, &str)> {
    let (authority, path) = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("ssh://"))
    {
        rest.split_once('/')?
    } else {
        let (authority, path) = url.split_once(':')?;
        if !authority.contains('@') {
            return None;
        }
        (authority, path)
    };
    // Strip user info (`git@`) and an optional port from the authority.
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() {
        None
    } else {
        Some((host, path))
    }
}

/// Display form of a git command for error messages, with secrets redacted.
fn command_label(args: &[&str]) -> String {
    if args.is_empty() {
        "git".to_string()
    } else {
        let args: Vec<&str> = args.iter().map(|arg| redact_arg(arg)).collect();
        format!("git {}", args.join(" "))
    }
}

/// Argument list for error messages, with secrets redacted.
pub(crate) fn arg_list(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| redact_arg(arg).to_string()).collect()
}

/// Replace an argument carrying an auth token, header, or credential with a placeholder.
fn redact_arg(arg: &str) -> &str {
    let lower = arg.to_ascii_lowercase();
    if SENSITIVE_ARG_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        "<redacted>"
    } else {
        arg
    }
}
