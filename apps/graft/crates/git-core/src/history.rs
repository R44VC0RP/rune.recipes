//! Fast commit log streaming, commit detail inspection, unpushed detection,
//! search/filtering, and branch comparison (Ahead / Behind).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::git_exec::{self, DEFAULT_TIMEOUT};
use crate::model::{
    BranchCompare, Commit, CommitDetails, FileChange, FileStatusKind, LineSelection, Result,
};

/// `git log` record format: fields separated by 0x1f, records by 0x1e.
const LOG_FORMAT: &str =
    "%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%cn%x1f%ce%x1f%ct%x1f%s%x1f%b%x1f%D%x1e";

/// Git's empty tree object id, used as the base when a range starts at a root commit.
const EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// Read paginated commits starting from `rev` (default `HEAD`), marking unpushed commits.
pub fn read_commits(
    repo_path: &Path,
    rev: Option<&str>,
    skip: usize,
    limit: usize,
    search_query: Option<&str>,
) -> Result<Vec<Commit>> {
    let unpushed = read_unpushed_shas(repo_path)?;

    let mut args = vec![
        "log".to_string(),
        format!("--format={LOG_FORMAT}"),
        format!("--skip={skip}"),
        "-n".to_string(),
        limit.to_string(),
    ];
    let query = search_query
        .map(str::trim)
        .filter(|query| !query.is_empty());
    if let Some(query) = query {
        args.push("--regexp-ignore-case".to_string());
        match query.strip_prefix("author:") {
            Some(author) if !author.trim().is_empty() => {
                args.push(format!("--author={}", author.trim()));
            }
            _ => args.push(format!("--grep={query}")),
        }
    }
    if let Some(rev) = rev.map(str::trim).filter(|rev| !rev.is_empty()) {
        args.push(rev.to_string());
    }

    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = match git_exec::run_git(repo_path, &arg_refs, DEFAULT_TIMEOUT) {
        Ok(output) => output,
        Err(err) => {
            // An unborn repository has no history yet, which is an empty log, not an error.
            if is_unborn_repository(repo_path) {
                return Ok(Vec::new());
            }
            return Err(err);
        }
    };

    let mut commits = parse_commits(&output.stdout, &unpushed);
    if commits.is_empty()
        && skip == 0
        && limit > 0
        && let Some(query) = query
        && is_short_sha(query)
    {
        commits = lookup_sha_commit(repo_path, query, &unpushed)?;
    }
    Ok(commits)
}

/// Read changed files and total +/- stats for one or more selected commits.
pub fn read_commit_details(repo_path: &Path, commits: &[Commit]) -> Result<CommitDetails> {
    let Some(newest) = commits.first() else {
        return Ok(CommitDetails {
            commits: Vec::new(),
            files: Vec::new(),
            total_additions: 0,
            total_deletions: 0,
        });
    };

    // A single commit diffs against its parent (or the empty tree when it is a root commit);
    // `-m --first-parent` makes `diff-tree` report a merge commit's changes instead of nothing.
    // A multi-select diffs the whole range from the oldest commit's parent to the newest.
    let revs: Vec<String> = if commits.len() == 1 {
        vec![
            "--root".to_string(),
            "--diff-merges=first-parent".to_string(),
            newest.sha.clone(),
        ]
    } else {
        let base = commits
            .last()
            .and_then(|oldest| oldest.parent_shas.first())
            .cloned()
            .unwrap_or_else(|| EMPTY_TREE_SHA.to_string());
        vec![base, newest.sha.clone()]
    };

    let mut numstat_args: Vec<&str> = vec![
        "diff-tree",
        "--no-commit-id",
        "-r",
        "--numstat",
        "-M",
        "-C",
        "-z",
    ];
    numstat_args.extend(revs.iter().map(String::as_str));
    let numstat = git_exec::run_git(repo_path, &numstat_args, DEFAULT_TIMEOUT)?;

    let mut status_args: Vec<&str> = vec![
        "diff-tree",
        "--no-commit-id",
        "-r",
        "--name-status",
        "-M",
        "-C",
        "-z",
    ];
    status_args.extend(revs.iter().map(String::as_str));
    let status = git_exec::run_git(repo_path, &status_args, DEFAULT_TIMEOUT)?;

    let mut files: BTreeMap<String, FileChange> = BTreeMap::new();
    for (additions, deletions, old_path, path) in parse_numstat(&numstat.stdout) {
        files.insert(
            path.clone(),
            file_change(
                path,
                old_path,
                FileStatusKind::Modified,
                additions,
                deletions,
            ),
        );
    }
    for (status, old_path, path) in parse_name_status(&status.stdout) {
        match files.get_mut(&path) {
            Some(file) => {
                file.status = status;
                if old_path.is_some() {
                    file.old_path = old_path;
                }
            }
            None => {
                files.insert(path.clone(), file_change(path, old_path, status, 0, 0));
            }
        }
    }
    let files: Vec<FileChange> = files.into_values().collect();
    let total_additions = files
        .iter()
        .fold(0u32, |total, file| total.saturating_add(file.additions));
    let total_deletions = files
        .iter()
        .fold(0u32, |total, file| total.saturating_add(file.deletions));

    Ok(CommitDetails {
        commits: commits.to_vec(),
        files,
        total_additions,
        total_deletions,
    })
}

/// Compute Ahead and Behind commit lists comparing HEAD against `base_branch`.
pub fn compare_branch(repo_path: &Path, base_branch: &str, limit: usize) -> Result<BranchCompare> {
    let ahead_range = format!("{base_branch}..HEAD");
    let behind_range = format!("HEAD..{base_branch}");
    Ok(BranchCompare {
        base_branch: base_branch.to_string(),
        ahead: read_commits(repo_path, Some(&ahead_range), 0, limit, None)?,
        behind: read_commits(repo_path, Some(&behind_range), 0, limit, None)?,
    })
}

/// Parse `Co-authored-by: Name <email>` trailers out of a commit body.
pub fn parse_co_authors(body: &str) -> Vec<crate::model::CoAuthor> {
    let mut authors = Vec::new();
    for line in body.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("co-authored-by") {
            continue;
        }
        let Some((name, email)) = value.trim().rsplit_once('<') else {
            continue;
        };
        let Some(email) = email.trim_end().strip_suffix('>') else {
            continue;
        };
        let (name, email) = (name.trim(), email.trim());
        if name.is_empty() || email.is_empty() {
            continue;
        }
        authors.push(crate::model::CoAuthor {
            name: name.to_string(),
            email: email.to_string(),
            username: github_username(email),
        });
    }
    authors
}

/// Format a Unix timestamp as relative ("2 hours ago") or absolute ("Dec 1, 2026 14:30").
pub fn format_timestamp(epoch_secs: i64, absolute: bool) -> String {
    // Timestamps outside jiff's supported range (corrupt commits) render empty.
    let Ok(timestamp) = jiff::Timestamp::from_second(epoch_secs) else {
        return String::new();
    };
    let zoned = timestamp.to_zoned(jiff::tz::TimeZone::system());
    if absolute {
        return zoned.strftime("%b %-d, %Y %H:%M").to_string();
    }

    let delta = jiff::Timestamp::now()
        .as_second()
        .saturating_sub(epoch_secs);
    if delta < MINUTE {
        "just now".to_string()
    } else if delta < HOUR {
        ago(delta / MINUTE, "minute")
    } else if delta < DAY {
        ago(delta / HOUR, "hour")
    } else if delta < 2 * DAY {
        "yesterday".to_string()
    } else if delta < WEEK {
        ago(delta / DAY, "day")
    } else if delta < 4 * WEEK {
        ago(delta / WEEK, "week")
    } else {
        zoned.strftime("%b %-d, %Y").to_string()
    }
}

/// SHAs reachable from HEAD but not from the current branch's upstream.
fn read_unpushed_shas(repo_path: &Path) -> Result<HashSet<String>> {
    let output =
        git_exec::run_git_allow_fail(repo_path, &["rev-list", "@{u}..HEAD"], DEFAULT_TIMEOUT)?;
    if output.exit_code != 0 {
        return Ok(HashSet::new());
    }
    Ok(output
        .stdout_str()
        .lines()
        .map(str::trim)
        .filter(|sha| !sha.is_empty())
        .map(str::to_string)
        .collect())
}

/// A repository whose HEAD has no commit exits 1 from `rev-parse` with no stderr;
/// a path that is not a repository exits 128 with a fatal message.
fn is_unborn_repository(repo_path: &Path) -> bool {
    let args = ["rev-parse", "--verify", "--quiet", "HEAD"];
    match git_exec::run_git_allow_fail(repo_path, &args, DEFAULT_TIMEOUT) {
        Ok(output) => output.exit_code != 0 && output.stderr.trim().is_empty(),
        Err(_) => false,
    }
}

/// A 4..=40 character hex string can name a commit by prefix.
fn is_short_sha(query: &str) -> bool {
    (4..=40).contains(&query.len()) && query.chars().all(|c| c.is_ascii_hexdigit())
}

/// Resolve a SHA prefix typed into search into the commit it names.
fn lookup_sha_commit(
    repo_path: &Path,
    prefix: &str,
    unpushed: &HashSet<String>,
) -> Result<Vec<Commit>> {
    let format_arg = format!("--format={LOG_FORMAT}");
    let args = ["log", "-n", "1", &format_arg, prefix];
    let output = git_exec::run_git_allow_fail(repo_path, &args, DEFAULT_TIMEOUT)?;
    if output.exit_code != 0 {
        return Ok(Vec::new());
    }
    Ok(parse_commits(&output.stdout, unpushed))
}

fn parse_commits(stdout: &[u8], unpushed: &HashSet<String>) -> Vec<Commit> {
    String::from_utf8_lossy(stdout)
        .split('\u{1e}')
        .filter_map(|record| parse_commit(record.trim_start_matches('\n'), unpushed))
        .collect()
}

fn parse_commit(record: &str, unpushed: &HashSet<String>) -> Option<Commit> {
    if record.is_empty() {
        return None;
    }
    let mut fields = record.splitn(12, '\u{1f}');
    let sha = fields.next()?.trim().to_string();
    if sha.is_empty() {
        return None;
    }
    let short_sha = fields.next()?.trim().to_string();
    let parent_shas: Vec<String> = fields
        .next()?
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let author_name = fields.next()?.to_string();
    let author_email = fields.next()?.to_string();
    let author_timestamp = fields.next()?.trim().parse().unwrap_or_default();
    let committer_name = fields.next()?.to_string();
    let committer_email = fields.next()?.to_string();
    let committer_timestamp = fields.next()?.trim().parse().unwrap_or_default();
    let summary = fields.next()?.to_string();
    let body = fields.next()?.trim_end().to_string();
    let decorations = fields.next().unwrap_or_default();

    let tags: Vec<String> = decorations
        .split(", ")
        .filter_map(|name| name.trim().strip_prefix("tag: "))
        .map(str::to_string)
        .collect();
    let co_authors = parse_co_authors(&body);
    let is_unpushed = unpushed.contains(&sha);

    Some(Commit {
        sha,
        short_sha,
        parent_shas,
        summary,
        body,
        author_name,
        author_email,
        author_timestamp,
        committer_name,
        committer_email,
        committer_timestamp,
        co_authors,
        tags,
        is_unpushed,
    })
}

/// Parse `diff-tree --numstat -z` records into (additions, deletions, old_path, path).
fn parse_numstat(bytes: &[u8]) -> Vec<(u32, u32, Option<String>, String)> {
    let mut entries = Vec::new();
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(record) = fields.next() {
        if record.is_empty() {
            continue;
        }
        let record = String::from_utf8_lossy(record);
        let Some((additions, rest)) = record.split_once('\t') else {
            continue;
        };
        let Some((deletions, path)) = rest.split_once('\t') else {
            continue;
        };
        let additions = additions.parse().unwrap_or(0);
        let deletions = deletions.parse().unwrap_or(0);
        // Renames and copies use an empty path field followed by the old and new path.
        if path.is_empty() {
            let old_path = fields
                .next()
                .map(|old| String::from_utf8_lossy(old).into_owned());
            let Some(path) = fields.next() else {
                break;
            };
            let path = String::from_utf8_lossy(path).into_owned();
            entries.push((additions, deletions, old_path, path));
        } else {
            entries.push((additions, deletions, None, path.to_string()));
        }
    }
    entries
}

/// Parse `diff-tree --name-status -z` records into (status, old_path, path).
fn parse_name_status(bytes: &[u8]) -> Vec<(FileStatusKind, Option<String>, String)> {
    let mut entries = Vec::new();
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(record) = fields.next() {
        if record.is_empty() {
            continue;
        }
        let status = String::from_utf8_lossy(record);
        let status = status.chars().next();
        let kind = match status {
            Some('A') => FileStatusKind::New,
            Some('D') => FileStatusKind::Deleted,
            Some('R') => FileStatusKind::Renamed,
            Some('C') => FileStatusKind::Copied,
            Some('U') => FileStatusKind::Conflicted,
            _ => FileStatusKind::Modified,
        };
        if matches!(status, Some('R' | 'C')) {
            let old_path = fields
                .next()
                .map(|old| String::from_utf8_lossy(old).into_owned());
            let Some(path) = fields.next() else {
                break;
            };
            let path = String::from_utf8_lossy(path).into_owned();
            entries.push((kind, old_path, path));
        } else {
            let Some(path) = fields.next() else {
                break;
            };
            let path = String::from_utf8_lossy(path).into_owned();
            entries.push((kind, None, path));
        }
    }
    entries
}

fn file_change(
    path: String,
    old_path: Option<String>,
    status: FileStatusKind,
    additions: u32,
    deletions: u32,
) -> FileChange {
    FileChange {
        path,
        old_path,
        status,
        staged_status: None,
        unstaged_status: None,
        is_submodule: false,
        conflict_markers: 0,
        additions,
        deletions,
        selection: LineSelection::All,
    }
}

/// GitHub login embedded in a `users.noreply.github.com` co-author email.
fn github_username(email: &str) -> Option<String> {
    let local = email.strip_suffix("@users.noreply.github.com")?;
    let user = local.rsplit_once('+').map_or(local, |(_, user)| user);
    if user.is_empty() {
        return None;
    }
    Some(user.to_string())
}

/// "1 minute ago" / "3 minutes ago" for a whole count and unit name.
fn ago(count: i64, unit: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{suffix} ago")
}
