//! Commit creation (with partial line staging, co-authors, amend), undo, revert, reset,
//! checkout commit, cherry-pick, interactive squash/reorder, tags, discard, and stashing.

use std::cmp::Reverse;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::diff;
use crate::git_exec;
use crate::model::{
    CoAuthor, CommitRequest, ConflictFile, FileChange, FileStatusKind, GitError, LineSelection,
    ResetMode, Result, StashEntry, TagInfo, UndoCommitInfo,
};

/// Stage selected files/lines (handling partial line selections!) and create or amend a commit.
pub fn create_commit(repo_path: &Path, req: &CommitRequest) -> Result<UndoCommitInfo> {
    if head_exists(repo_path)? {
        git_exec::run_git(
            repo_path,
            &["reset", "-q", "HEAD"],
            git_exec::DEFAULT_TIMEOUT,
        )?;
    }

    for file in &req.files {
        stage_file(repo_path, file)?;
    }

    let message = format_message(&req.summary, &req.description, &req.co_authors);
    let mut args = vec!["commit"];
    if req.amend {
        args.push("--amend");
    }
    args.extend_from_slice(&["-F", "-"]);
    let output = git_exec::run_git_with_stdin_env(
        repo_path,
        &args,
        Some(message.as_bytes()),
        &[],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    ensure_success(repo_path, &args, output)?;

    let output = git_exec::run_git(
        repo_path,
        &["log", "-1", "--format=%H%x1f%h%x1f%at"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let stdout = output.stdout_str();
    let mut fields = stdout.trim().split('\x1f');
    let (Some(sha), Some(short_sha), Some(timestamp)) =
        (fields.next(), fields.next(), fields.next())
    else {
        return Err(GitError::InvalidInput(
            "missing commit metadata after commit".into(),
        ));
    };
    let timestamp = timestamp
        .parse::<i64>()
        .map_err(|_| GitError::InvalidInput(format!("invalid commit timestamp: {timestamp}")))?;

    Ok(UndoCommitInfo {
        sha: sha.to_string(),
        short_sha: short_sha.to_string(),
        summary: req.summary.trim().to_string(),
        body: req.description.trim().to_string(),
        co_authors: req.co_authors.clone(),
        timestamp,
    })
}

/// Undo the most recent local commit (`git reset --soft HEAD~1`), preserving working tree.
pub fn undo_last_commit(repo_path: &Path) -> Result<()> {
    let parent = git_exec::run_git_allow_fail(
        repo_path,
        &["rev-parse", "--verify", "HEAD~1"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    if parent.exit_code == 0 {
        git_exec::run_git(
            repo_path,
            &["reset", "--soft", "HEAD~1"],
            git_exec::DEFAULT_TIMEOUT,
        )?;
    } else {
        git_exec::run_git(
            repo_path,
            &["update-ref", "-d", "HEAD"],
            git_exec::DEFAULT_TIMEOUT,
        )?;
    }
    Ok(())
}

/// Revert a specific commit SHA (`git revert`).
pub fn revert_commit(repo_path: &Path, sha: &str) -> Result<()> {
    let args = ["revert", "--no-edit", sha];
    let output = git_exec::run_git_allow_fail(repo_path, &args, git_exec::DEFAULT_TIMEOUT)?;
    ensure_success(repo_path, &args, output)
}

/// Reset current branch to a target commit SHA with soft/mixed/hard mode.
pub fn reset_to_commit(repo_path: &Path, sha: &str, mode: ResetMode) -> Result<()> {
    let flag = match mode {
        ResetMode::Soft => "--soft",
        ResetMode::Mixed => "--mixed",
        ResetMode::Hard => "--hard",
    };
    git_exec::run_git(repo_path, &["reset", flag, sha], git_exec::DEFAULT_TIMEOUT)?;
    Ok(())
}

/// Check out a specific commit SHA in detached HEAD mode.
pub fn checkout_commit(repo_path: &Path, sha: &str) -> Result<()> {
    git_exec::run_git(
        repo_path,
        &["checkout", "--detach", sha],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

/// Cherry-pick one or more commits onto `target_branch` (switches to target branch first if needed).
pub fn cherry_pick_commits(repo_path: &Path, target_branch: &str, shas: &[String]) -> Result<()> {
    if shas.is_empty() {
        return Err(GitError::InvalidInput(
            "no commits selected to cherry-pick".into(),
        ));
    }

    // The selection arrives in display order (newest first); apply oldest first.
    let ordered = sort_oldest_first(repo_path, shas)?;

    let current = git_exec::run_git(
        repo_path,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    if current.stdout_str().trim() != target_branch {
        git_exec::run_git(
            repo_path,
            &["checkout", target_branch],
            git_exec::DEFAULT_TIMEOUT,
        )?;
    }

    let mut args = vec!["cherry-pick", "--empty=keep", "-m", "1"];
    args.extend(ordered.iter().map(String::as_str));
    let output = git_exec::run_git_allow_fail(repo_path, &args, git_exec::DEFAULT_TIMEOUT)?;
    ensure_success(repo_path, &args, output)
}

/// Squash `source_shas` onto `target_sha` with a combined `summary` and `description`
/// using non-interactive rebase (`GIT_SEQUENCE_EDITOR` + `GIT_EDITOR`).
pub fn squash_commits(
    repo_path: &Path,
    target_sha: &str,
    source_shas: &[String],
    summary: &str,
    description: &str,
) -> Result<()> {
    if source_shas.is_empty() {
        return Err(GitError::InvalidInput(
            "no commits selected to squash".into(),
        ));
    }

    let mut involved = vec![resolve_commit(repo_path, target_sha)?];
    involved.extend(
        source_shas
            .iter()
            .map(|sha| resolve_commit(repo_path, sha))
            .collect::<Result<Vec<_>>>()?,
    );
    // The oldest involved commit is picked and every later one folds into it.
    let involved = sort_oldest_first(repo_path, &involved)?;
    let base = rebase_base(repo_path, &involved)?;

    let mut temp = TempFiles::new();
    let message = format_message(summary, description, &[]);
    let message_path = temp.write("message", &message, false)?;
    let editor_script = format!(
        "#!/bin/sh\ncat {} > \"$1\"\n",
        shell_quote(&shell_path(&message_path))
    );
    let editor_path = temp.write("message-editor.sh", &editor_script, true)?;

    let sequence_script = r#"#!/bin/sh
set -e
todo="$1"
tmp="$todo.graft"
awk -v involved='__INVOLVED__' '
BEGIN {
    n = split(involved, list, " ");
    for (i = 1; i <= n; i++) wanted[list[i]] = i;
}
{
    line[NR] = $0;
    action = $1;
    sha = $2;
    if (action ~ /^(pick|p|reword|r|edit|e|squash|s|fixup|f|drop|d)$/ && length(sha) > 0) {
        for (full in wanted) {
            if (index(sha, full) == 1 || index(full, sha) == 1) {
                involved_line[wanted[full]] = NR;
                skip[NR] = 1;
                break;
            }
        }
    }
}
END {
    for (j = 1; j <= n; j++) if (involved_line[j] == 0) exit 1;
    for (i = 1; i <= NR; i++) {
        if (i == involved_line[1]) {
            picked = line[i];
            sub(/^[^ \t]+/, "pick", picked);
            print picked;
            for (j = 2; j <= n; j++) {
                squashed = line[involved_line[j]];
                sub(/^[^ \t]+/, "squash", squashed);
                print squashed;
            }
            continue;
        }
        if (skip[i]) continue;
        print line[i];
    }
}
' "$todo" > "$tmp"
mv "$tmp" "$todo"
"#
    .replace("__INVOLVED__", &involved.join(" "));
    let sequence_path = temp.write("sequence-editor.sh", &sequence_script, true)?;

    let sequence_editor = shell_quote(&shell_path(&sequence_path));
    let editor = shell_quote(&shell_path(&editor_path));
    let env = [
        ("GIT_SEQUENCE_EDITOR", sequence_editor.as_str()),
        ("GIT_EDITOR", editor.as_str()),
    ];
    let mut args = vec!["rebase", "-i"];
    match base.as_deref() {
        Some(base) => args.push(base),
        None => args.push("--root"),
    }
    run_rebase(repo_path, &args, &env)
}

/// Reorder commits by moving `moved_shas` immediately before `before_sha` (or after if None)
/// using non-interactive rebase (`GIT_SEQUENCE_EDITOR`).
pub fn reorder_commits(
    repo_path: &Path,
    moved_shas: &[String],
    before_sha: Option<&str>,
) -> Result<()> {
    if moved_shas.is_empty() {
        return Err(GitError::InvalidInput("no commits selected to move".into()));
    }

    let moved = moved_shas
        .iter()
        .map(|sha| resolve_commit(repo_path, sha))
        .collect::<Result<Vec<_>>>()?;
    let before = match before_sha {
        Some(sha) => Some(resolve_commit(repo_path, sha)?),
        None => None,
    };
    let mut involved = moved.clone();
    if let Some(before) = &before {
        involved.push(before.clone());
    }
    let base = rebase_base(repo_path, &involved)?;

    let mut temp = TempFiles::new();
    let sequence_script = r#"#!/bin/sh
set -e
todo="$1"
tmp="$todo.graft"
awk -v moved='__MOVED__' -v before='__BEFORE__' '
BEGIN {
    n = split(moved, list, " ");
    for (i = 1; i <= n; i++) wanted[list[i]] = i;
}
{
    line[NR] = $0;
    action = $1;
    sha = $2;
    if (action ~ /^(pick|p|reword|r|edit|e|squash|s|fixup|f|drop|d)$/ && length(sha) > 0) {
        matched = 0;
        for (full in wanted) {
            if (index(sha, full) == 1 || index(full, sha) == 1) {
                moved_line[wanted[full]] = NR;
                skip[NR] = 1;
                matched = 1;
                break;
            }
        }
        if (!matched && length(before) > 0 && (index(sha, before) == 1 || index(before, sha) == 1)) {
            before_line = NR;
        }
    }
}
END {
    for (j = 1; j <= n; j++) if (moved_line[j] == 0) exit 1;
    if (length(before) > 0 && before_line == 0) exit 1;
    for (i = 1; i <= NR; i++) {
        if (skip[i]) continue;
        if (i == before_line) {
            for (j = 1; j <= n; j++) print line[moved_line[j]];
        }
        print line[i];
    }
    if (length(before) == 0) {
        for (j = 1; j <= n; j++) print line[moved_line[j]];
    }
}
' "$todo" > "$tmp"
mv "$tmp" "$todo"
"#
    .replace("__MOVED__", &moved.join(" "))
    .replace("__BEFORE__", before.as_deref().unwrap_or(""));
    let sequence_path = temp.write("sequence-editor.sh", &sequence_script, true)?;

    let sequence_editor = shell_quote(&shell_path(&sequence_path));
    let env = [("GIT_SEQUENCE_EDITOR", sequence_editor.as_str())];
    let mut args = vec!["rebase", "-i"];
    match base.as_deref() {
        Some(base) => args.push(base),
        None => args.push("--root"),
    }
    run_rebase(repo_path, &args, &env)
}

/// Discard working tree changes for specific files (untracked files moved to Trash if possible).
pub fn discard_files(repo_path: &Path, files: &[FileChange], permanently: bool) -> Result<()> {
    let mut checkout_paths: Vec<&str> = Vec::new();
    for file in files {
        match file.status {
            FileStatusKind::Untracked => {
                remove_working_path(repo_path, &file.path, permanently)?;
            }
            FileStatusKind::New | FileStatusKind::Copied => {
                unstage_path(repo_path, &file.path)?;
                remove_working_path(repo_path, &file.path, permanently)?;
            }
            FileStatusKind::Renamed => {
                if let Some(old_path) = file.old_path.as_deref() {
                    unstage_path(repo_path, &file.path)?;
                    remove_working_path(repo_path, &file.path, permanently)?;
                    checkout_paths.push(old_path);
                } else {
                    checkout_paths.push(&file.path);
                }
            }
            _ => checkout_paths.push(&file.path),
        }
    }

    if !checkout_paths.is_empty() {
        let mut args = vec!["checkout", "HEAD", "--"];
        args.extend(checkout_paths);
        git_exec::run_git(repo_path, &args, git_exec::DEFAULT_TIMEOUT)?;
    }
    Ok(())
}

/// Discard only selected lines of a single file using reverse patch application.
pub fn discard_selected_lines(
    repo_path: &Path,
    file: &FileChange,
    selection: &LineSelection,
) -> Result<()> {
    let file_diff = diff::read_working_tree_diff(repo_path, file, false, 3, true)?;
    let Some(patch) = diff::build_partial_patch(&file_diff, selection, true) else {
        return Ok(());
    };
    let args = ["apply", "--unidiff-zero", "--whitespace=nowarn", "-"];
    let output = git_exec::run_git_with_stdin_env(
        repo_path,
        &args,
        Some(patch.as_bytes()),
        &[],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    ensure_success(repo_path, &args, output)
}

/// Discard ALL uncommitted changes (tracked + untracked) in the working tree.
pub fn discard_all_changes(repo_path: &Path) -> Result<()> {
    let status = crate::status::read_status(repo_path)?;
    let untracked: Vec<FileChange> = status
        .files
        .into_iter()
        .filter(|file| file.status == FileStatusKind::Untracked)
        .collect();
    discard_files(repo_path, &untracked, false)?;
    git_exec::run_git(
        repo_path,
        &["reset", "--hard", "HEAD"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

/// Append a pattern (file path or `*.ext`) to the repository's `.gitignore`.
pub fn ignore_pattern(repo_path: &Path, pattern: &str) -> Result<()> {
    let path = repo_path.join(".gitignore");
    let mut content = match std::fs::read(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err.into()),
    };
    if !content.is_empty() && !content.ends_with(b"\n") {
        content.push(b'\n');
    }
    content.extend_from_slice(pattern.as_bytes());
    content.push(b'\n');
    std::fs::write(&path, content)?;
    Ok(())
}

/// List all git stashes with parsed branch name and changed files.
pub fn list_stashes(repo_path: &Path) -> Result<Vec<StashEntry>> {
    let output = git_exec::run_git(
        repo_path,
        &["stash", "list", "--format=%gd%x1f%at%x1f%gs"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let stdout = output.stdout_str();
    let mut stashes = Vec::new();
    for (position, line) in stdout.lines().enumerate() {
        let mut fields = line.splitn(3, '\x1f');
        let (Some(ref_name), Some(timestamp), Some(subject)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let index = ref_name
            .strip_prefix("stash@{")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(|index| index.parse().ok())
            .unwrap_or(position);
        let timestamp = timestamp
            .parse::<i64>()
            .map_err(|_| GitError::InvalidInput(format!("invalid stash timestamp: {timestamp}")))?;
        let (branch_name, message) = parse_stash_subject(subject);
        stashes.push(StashEntry {
            index,
            ref_name: ref_name.to_string(),
            branch_name,
            message,
            timestamp,
            files: stash_files(repo_path, ref_name)?,
        });
    }
    Ok(stashes)
}

/// Stash all uncommitted changes (including untracked) tagged for `branch_name`.
pub fn stash_all_changes(repo_path: &Path, branch_name: &str) -> Result<()> {
    let status = git_exec::run_git(
        repo_path,
        &["status", "--porcelain", "--untracked-files=normal"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    if status.stdout_str().trim().is_empty() {
        return Ok(());
    }

    let message = format!("!!Graft<{branch_name}>");
    git_exec::run_git(
        repo_path,
        &["stash", "push", "-u", "-m", &message],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

/// Restore (pop or apply) a stash entry by index.
pub fn restore_stash(repo_path: &Path, index: usize, drop_after: bool) -> Result<()> {
    let stash_ref = format!("stash@{{{index}}}");
    let action = if drop_after { "pop" } else { "apply" };
    git_exec::run_git(
        repo_path,
        &["stash", action, &stash_ref],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

/// Discard (drop) a stash entry by index.
pub fn drop_stash(repo_path: &Path, index: usize) -> Result<()> {
    let stash_ref = format!("stash@{{{index}}}");
    git_exec::run_git(
        repo_path,
        &["stash", "drop", &stash_ref],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

/// List tags in the repository.
pub fn list_tags(repo_path: &Path) -> Result<Vec<TagInfo>> {
    let output = git_exec::run_git(
        repo_path,
        &[
            "tag",
            "--sort=-creatordate",
            "--format=%(refname)\t%(objecttype)\t%(objectname)\t%(*objectname)",
        ],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    // Keep local tag listing strictly offline so repo refreshes stay <20ms.
    let stdout = output.stdout_str();
    let mut tags = Vec::new();
    for line in stdout.lines() {
        let mut fields = line.splitn(4, '\t');
        let (Some(ref_name), Some(object_type), Some(object_sha)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some(name) = ref_name.strip_prefix("refs/tags/") else {
            continue;
        };
        let peeled = fields.next().unwrap_or("");
        let is_annotated = object_type == "tag";
        let target_sha = if is_annotated && !peeled.is_empty() {
            peeled
        } else {
            object_sha
        };
        tags.push(TagInfo {
            name: name.to_string(),
            target_sha: target_sha.to_string(),
            is_annotated,
            is_pushed: false,
        });
    }
    Ok(tags)
}

/// Create a lightweight or annotated tag at `target_sha`.
pub fn create_tag(
    repo_path: &Path,
    name: &str,
    target_sha: &str,
    message: Option<&str>,
) -> Result<()> {
    let mut args = vec!["tag"];
    if let Some(message) = message {
        args.extend_from_slice(&["-a", "-m", message]);
    }
    args.push(name);
    args.push(target_sha);
    git_exec::run_git(repo_path, &args, git_exec::DEFAULT_TIMEOUT)?;
    Ok(())
}

/// Delete a local tag (and optionally push deletion to origin).
pub fn delete_tag(repo_path: &Path, name: &str, delete_remote: bool) -> Result<()> {
    git_exec::run_git(repo_path, &["tag", "-d", name], git_exec::DEFAULT_TIMEOUT)?;
    if delete_remote {
        let refspec = format!(":refs/tags/{name}");
        git_exec::run_git(
            repo_path,
            &["push", "origin", &refspec],
            git_exec::NETWORK_TIMEOUT,
        )?;
    }
    Ok(())
}

fn head_exists(repo_path: &Path) -> Result<bool> {
    let output = git_exec::run_git_allow_fail(
        repo_path,
        &["rev-parse", "--verify", "HEAD"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(output.exit_code == 0)
}

fn stage_file(repo_path: &Path, file: &FileChange) -> Result<()> {
    match &file.selection {
        LineSelection::None => Ok(()),
        LineSelection::All => stage_file_paths(repo_path, file),
        LineSelection::Partial(_) => stage_file_lines(repo_path, file),
    }
}

fn stage_file_paths(repo_path: &Path, file: &FileChange) -> Result<()> {
    match file.status {
        FileStatusKind::Deleted => {
            git_exec::run_git(
                repo_path,
                &["rm", "--cached", "--ignore-unmatch", "--", &file.path],
                git_exec::DEFAULT_TIMEOUT,
            )?;
        }
        FileStatusKind::Renamed => {
            let mut args = vec!["add", "-A", "--"];
            if let Some(old_path) = file.old_path.as_deref() {
                args.push(old_path);
            }
            args.push(&file.path);
            git_exec::run_git(repo_path, &args, git_exec::DEFAULT_TIMEOUT)?;
        }
        _ => {
            git_exec::run_git(
                repo_path,
                &["add", "--", &file.path],
                git_exec::DEFAULT_TIMEOUT,
            )?;
        }
    }
    Ok(())
}

fn stage_file_lines(repo_path: &Path, file: &FileChange) -> Result<()> {
    let old_path = match (file.status, file.old_path.as_deref()) {
        (FileStatusKind::Renamed, Some(old_path)) => Some(old_path),
        _ => None,
    };
    // A rename has to be in the index before the diff is read, or git treats the
    // new name as untracked and the diff loses the rename.
    if let Some(old_path) = old_path {
        prepare_renamed_index_entry(repo_path, old_path, &file.path)?;
    }
    let file_diff = diff::read_working_tree_diff(repo_path, file, false, 3, true)?;
    let Some(patch) = diff::build_partial_patch(&file_diff, &file.selection, false) else {
        if let Some(old_path) = old_path {
            unstage_path(repo_path, old_path)?;
            unstage_path(repo_path, &file.path)?;
        }
        return Ok(());
    };
    let args = [
        "apply",
        "--cached",
        "--unidiff-zero",
        "--whitespace=nowarn",
        "-",
    ];
    let output = git_exec::run_git_with_stdin_env(
        repo_path,
        &args,
        Some(patch.as_bytes()),
        &[],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    ensure_success(repo_path, &args, output)
}

/// Point the renamed path at the blob the old name had in HEAD so the partial
/// patch, which is written against the new name, applies on top of it.
fn prepare_renamed_index_entry(repo_path: &Path, old_path: &str, new_path: &str) -> Result<()> {
    git_exec::run_git(
        repo_path,
        &["rm", "--cached", "--ignore-unmatch", "--", old_path],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let output = git_exec::run_git(
        repo_path,
        &["ls-tree", "HEAD", "--", old_path],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let stdout = output.stdout_str();
    let mut fields = stdout.split_whitespace();
    let (Some(mode), Some(_), Some(oid)) = (fields.next(), fields.next(), fields.next()) else {
        return Err(GitError::InvalidInput(format!(
            "renamed file {new_path} has no {old_path} entry in HEAD"
        )));
    };
    git_exec::run_git(
        repo_path,
        &["update-index", "--add", "--cacheinfo", mode, oid, new_path],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

fn format_message(summary: &str, description: &str, co_authors: &[CoAuthor]) -> String {
    let mut message = summary.trim().to_string();
    let description = description.trim();
    if !description.is_empty() {
        message.push_str("\n\n");
        message.push_str(description);
    }
    if !co_authors.is_empty() {
        let trailers: Vec<String> = co_authors
            .iter()
            .map(|co_author| {
                format!(
                    "Co-authored-by: {} <{}>",
                    co_author.name.trim(),
                    co_author.email.trim()
                )
            })
            .collect();
        message.push_str("\n\n");
        message.push_str(&trailers.join("\n"));
    }
    message.push('\n');
    message
}

fn resolve_commit(repo_path: &Path, sha: &str) -> Result<String> {
    let output = git_exec::run_git(
        repo_path,
        &["rev-parse", "--verify", &format!("{sha}^{{commit}}")],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(output.stdout_str().trim().to_string())
}

/// Commits ordered by their position in `git rev-list --topo-order HEAD`, oldest
/// first. Commits that are not reachable from HEAD keep their relative order at the end.
fn sort_oldest_first(repo_path: &Path, commits: &[String]) -> Result<Vec<String>> {
    let output = git_exec::run_git(
        repo_path,
        &["rev-list", "--topo-order", "HEAD"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let history = output.stdout_str();
    let mut sorted = commits.to_vec();
    // rev-list lists newest first, so a later position is an older commit. Commits
    // that are not reachable from HEAD sort last in their relative order.
    sorted.sort_by_key(|commit| {
        let position = history
            .lines()
            .position(|line| line == commit.as_str())
            .unwrap_or(0);
        Reverse(position)
    });
    Ok(sorted)
}

/// Parent of the oldest commit in `commits`, or `None` when it is a root commit.
fn rebase_base(repo_path: &Path, commits: &[String]) -> Result<Option<String>> {
    let output = git_exec::run_git(
        repo_path,
        &["rev-list", "--topo-order", "HEAD"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let history = output.stdout_str();
    let mut oldest: Option<(usize, &str)> = None;
    for commit in commits {
        let position = history
            .lines()
            .position(|line| line == commit.as_str())
            .ok_or_else(|| {
                GitError::InvalidInput(format!("commit {commit} is not reachable from HEAD"))
            })?;
        if oldest.is_none_or(|(oldest_position, _)| position > oldest_position) {
            oldest = Some((position, commit.as_str()));
        }
    }
    let Some((_, oldest)) = oldest else {
        return Ok(None);
    };

    let parent = git_exec::run_git_allow_fail(
        repo_path,
        &["rev-parse", "--verify", &format!("{oldest}^")],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    if parent.exit_code == 0 {
        Ok(Some(parent.stdout_str().trim().to_string()))
    } else {
        Ok(None)
    }
}

fn run_rebase(repo_path: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<()> {
    match git_exec::run_git_with_stdin_env(repo_path, args, None, env, git_exec::DEFAULT_TIMEOUT) {
        Ok(output) => ensure_success(repo_path, args, output),
        Err(GitError::CommandFailed { code, stderr, .. }) => failure(repo_path, args, code, stderr),
        Err(err) => Err(err),
    }
}

fn ensure_success(repo_path: &Path, args: &[&str], output: git_exec::GitOutput) -> Result<()> {
    if output.exit_code == 0 {
        return Ok(());
    }
    failure(repo_path, args, output.exit_code, output.stderr)
}

/// Map a failed git invocation to `Conflict` when unmerged paths remain.
fn failure(repo_path: &Path, args: &[&str], code: i32, stderr: String) -> Result<()> {
    let conflicts = conflicted_files(repo_path)?;
    if conflicts.is_empty() {
        Err(GitError::CommandFailed {
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            code,
            stderr,
        })
    } else {
        Err(GitError::Conflict {
            count: conflicts.len(),
            files: conflicts,
        })
    }
}

fn conflicted_files(repo_path: &Path) -> Result<Vec<ConflictFile>> {
    let output = git_exec::run_git(
        repo_path,
        &["status", "--porcelain=v1", "-z", "--untracked-files=no"],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    let mut conflicts = Vec::new();
    for entry in output.stdout.split(|byte| *byte == 0) {
        if entry.len() < 4 {
            continue;
        }
        let our_status = entry[0] as char;
        let their_status = entry[1] as char;
        if !is_unmerged(our_status, their_status) {
            continue;
        }
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        conflicts.push(ConflictFile {
            conflict_markers: crate::status::count_conflict_markers(repo_path, &path),
            path,
            our_status: our_status.to_string(),
            their_status: their_status.to_string(),
        });
    }
    Ok(conflicts)
}

fn is_unmerged(our_status: char, their_status: char) -> bool {
    matches!(
        (our_status, their_status),
        ('D', 'D') | ('A', 'U') | ('U', 'D') | ('U', 'A') | ('D', 'U') | ('A', 'A') | ('U', 'U')
    )
}

fn unstage_path(repo_path: &Path, path: &str) -> Result<()> {
    git_exec::run_git(
        repo_path,
        &["reset", "-q", "HEAD", "--", path],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(())
}

fn remove_working_path(repo_path: &Path, rel_path: &str, permanently: bool) -> Result<()> {
    let path = repo_path.join(rel_path);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };

    #[cfg(target_os = "macos")]
    if !permanently && let Some(home) = dirs::home_dir() {
        return move_to_trash(&path, &home.join(".Trash"));
    }

    #[cfg(target_os = "linux")]
    if !permanently && let Some(trash_dir) = linux_trash_dir() {
        return move_to_trash(&path, &trash_dir);
    }

    // Windows has no per-user Trash directory, so a soft discard still removes the path (as it
    // would in the browser build, which never gets here: it has no disk).
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = permanently;

    if metadata.file_type().is_dir() {
        std::fs::remove_dir_all(&path)?;
    } else {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Existing freedesktop trash directory (`$XDG_DATA_HOME/Trash/files`, usually
/// `~/.local/share/Trash/files`), if the user has one.
#[cfg(target_os = "linux")]
fn linux_trash_dir() -> Option<PathBuf> {
    let trash_dir = dirs::data_dir()?.join("Trash/files");
    trash_dir.is_dir().then_some(trash_dir)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn move_to_trash(path: &Path, trash_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(trash_dir)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| GitError::InvalidInput(format!("invalid path: {}", path.display())))?;
    let mut target = trash_dir.join(file_name);
    if target.exists() {
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.to_string_lossy().into_owned());
        let extension = path
            .extension()
            .map(|extension| format!(".{}", extension.to_string_lossy()))
            .unwrap_or_default();
        let mut suffix = 2;
        while target.exists() {
            target = trash_dir.join(format!("{stem} {suffix}{extension}"));
            suffix += 1;
        }
    }
    std::fs::rename(path, &target)?;
    Ok(())
}

fn stash_files(repo_path: &Path, stash_ref: &str) -> Result<Vec<FileChange>> {
    let output = git_exec::run_git(
        repo_path,
        &["stash", "show", "--name-status", "-u", "-z", stash_ref],
        git_exec::DEFAULT_TIMEOUT,
    )?;
    Ok(parse_name_status(&output.stdout))
}

fn parse_name_status(bytes: &[u8]) -> Vec<FileChange> {
    let mut fields = bytes.split(|byte| *byte == 0);
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let Some(code) = status.first().map(|byte| *byte as char) else {
            continue;
        };
        let Some(path) = fields.next() else {
            break;
        };
        let path = String::from_utf8_lossy(path).into_owned();
        let (path, old_path) = if matches!(code, 'R' | 'C') {
            let Some(new_path) = fields.next() else {
                break;
            };
            (String::from_utf8_lossy(new_path).into_owned(), Some(path))
        } else {
            (path, None)
        };
        files.push(FileChange {
            path,
            old_path,
            status: status_kind(code),
            staged_status: None,
            unstaged_status: None,
            is_submodule: false,
            conflict_markers: 0,
            additions: 0,
            deletions: 0,
            selection: LineSelection::All,
        });
    }
    files
}

fn status_kind(code: char) -> FileStatusKind {
    match code {
        'A' => FileStatusKind::New,
        'D' => FileStatusKind::Deleted,
        'R' => FileStatusKind::Renamed,
        'C' => FileStatusKind::Copied,
        'U' => FileStatusKind::Conflicted,
        _ => FileStatusKind::Modified,
    }
}

fn parse_stash_subject(subject: &str) -> (String, String) {
    let subject = subject.trim();
    let rest = subject
        .strip_prefix("WIP on ")
        .or_else(|| subject.strip_prefix("On "));
    if let Some(rest) = rest
        && let Some((branch, message)) = rest.split_once(": ")
    {
        if let Some(marked) = stash_marker_branch(message) {
            return (marked.to_string(), String::new());
        }
        return (branch.to_string(), message.to_string());
    }
    if let Some(marked) = stash_marker_branch(subject) {
        return (marked.to_string(), String::new());
    }
    (String::new(), subject.to_string())
}

fn stash_marker_branch(subject: &str) -> Option<&str> {
    let branch = subject
        .trim()
        .strip_prefix("!!Graft<")
        .or_else(|| subject.strip_prefix("!!GitRune<"))?
        .strip_suffix('>')?;
    (!branch.is_empty()).then_some(branch)
}

struct TempFiles {
    paths: Vec<PathBuf>,
}

impl TempFiles {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn write(&mut self, name: &str, contents: &str, executable: bool) -> Result<PathBuf> {
        let path = unique_temp_path(name);
        std::fs::write(&path, contents)?;
        self.paths.push(path.clone());
        if executable {
            make_executable(&path)?;
        }
        Ok(path)
    }
}

/// Let Git run an editor script directly. Git for Windows runs it through its bundled `sh`,
/// which ignores mode bits.
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        for path in &self.paths {
            if let Err(err) = std::fs::remove_file(path) {
                tracing::warn!(
                    path = %path.display(),
                    %err,
                    "failed to remove temporary git script"
                );
            }
        }
    }
}

fn unique_temp_path(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    std::env::temp_dir().join(format!("graft-{}-{nanos}-{name}", std::process::id()))
}

/// Path as Git's POSIX shell sees it: Git for Windows runs `GIT_SEQUENCE_EDITOR` and
/// `GIT_EDITOR` through its bundled `sh`, which wants forward slashes.
fn shell_path(path: &Path) -> String {
    let path = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
