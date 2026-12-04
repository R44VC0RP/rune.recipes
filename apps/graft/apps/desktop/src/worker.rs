//! Background Git & GitHub worker thread + debounced filesystem watcher (`notify`).
//! Keeps all I/O completely off the Rune 120 Hz render thread.
//!
//! In the browser (wasm32) there are no threads, processes or files: the same channels are
//! answered on the UI thread, inside `poll`, by the in-memory demo repository (`web_git.rs`).

use std::collections::HashMap;
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::mpsc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

use git_core::*;
#[cfg(not(target_arch = "wasm32"))]
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rune::{Tx, Waker};

use crate::state::{AppState, Banner, BgCommand, BgEvent, Foldout};

/// Quiet period a burst of filesystem changes must reach before the UI is told to refresh.
#[cfg(not(target_arch = "wasm32"))]
const FS_DEBOUNCE: Duration = Duration::from_millis(400);
/// How often the worker checks the debounce deadline while a repository is watched.
#[cfg(not(target_arch = "wasm32"))]
const FS_TICK: Duration = Duration::from_millis(50);
/// Commits read per History page, and per side of Compare to Branch.
#[cfg(not(target_arch = "wasm32"))]
const COMMIT_PAGE: usize = 100;
// A rejected-push banner clears once either of these successes lands.
const PUSH_SUCCEEDED: &str = "Pushed to origin";
const PULL_SUCCEEDED: &str = "Pulled from origin";

/// Spawn the background worker thread and wire channels onto `AppState`.
#[cfg(not(target_arch = "wasm32"))]
pub fn start_worker(s: &mut AppState, waker: Waker) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<BgCommand>();
    let (event_tx, event_rx) = mpsc::channel::<BgEvent>();
    s.bg_tx = Some(cmd_tx);
    s.bg_rx = Some(event_rx);

    let spawned = std::thread::Builder::new()
        .name("graft-worker".to_string())
        .spawn(move || worker_loop(cmd_rx, event_tx, waker));
    if let Err(err) = spawned {
        tracing::error!(%err, "failed to spawn graft-worker");
    }
}

/// The browser's worker: the same channels, answered by the demo repository (`web_git.rs`) on
/// the UI thread when `poll` drains them. It never needs waking: what asks for it runs in a
/// handler, and Rune polls again after every handler.
#[cfg(target_arch = "wasm32")]
pub fn start_worker(s: &mut AppState, _waker: Waker) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<BgCommand>();
    let (event_tx, event_rx) = mpsc::channel::<BgEvent>();
    s.bg_tx = Some(cmd_tx);
    s.bg_rx = Some(event_rx);
    crate::web_git::attach(cmd_rx, event_tx);
}

/// Drain all pending `BgEvent`s on the UI thread inside `poll`. Returns true if visible state changed.
pub fn drain_events(s: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    s.clock_secs = t;

    let toast_count = s.toasts.len();
    s.toasts.retain(|toast| toast.expires_at > t);
    let mut changed = s.toasts.len() != toast_count;
    if changed {
        // Let an expired toast play its exit instead of vanishing between frames.
        tx.animated();
    }

    auto_fetch(s, t);

    // In the browser the demo repository answers here; an answer can ask again (a refresh asks
    // for the selected file's diff), so it runs until it has nothing left, a few rounds at most.
    #[cfg(target_arch = "wasm32")]
    for _ in 0..8 {
        if !crate::web_git::answer() {
            break;
        }
        changed |= apply_pending(s, tx);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        changed |= apply_pending(s, tx);
    }
    changed
}

/// Apply every event waiting on the channel.
fn apply_pending(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut events = Vec::new();
    if let Some(rx) = &s.bg_rx {
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
    }
    let mut changed = false;
    for event in events {
        changed |= apply_event(s, event, tx);
    }
    changed
}

/// Apply one `BgEvent` to `AppState`.
pub fn apply_event(s: &mut AppState, ev: BgEvent, tx: &mut Tx) -> bool {
    match ev {
        BgEvent::AppBootstrapped {
            store,
            editors,
            shells,
        } => {
            s.sidebar_width = (store.prefs.sidebar_width as f32).clamp(200.0, 520.0);
            s.commit_files_width = (store.prefs.commit_files_width as f32).clamp(180.0, 460.0);
            s.store = store;
            s.editors = editors;
            s.shells = shells;
            tx.instant();
            if s.store.accounts.is_empty() {
                s.send_bg(BgCommand::DiscoverGitHubAccount);
            }
            s.request_refresh();
            s.request_github_metadata();
            true
        }
        BgEvent::RepoRefreshed {
            repo_path,
            mut status,
            branches,
            worktrees,
            commits,
            tags,
            gitignore,
            repo_user_name,
            repo_user_email,
        } => {
            if s.active_repo_path().as_deref() != Some(repo_path.as_path()) {
                return false;
            }
            // Line selections belong to file paths, so they survive the snapshot swap.
            let selections: HashMap<String, LineSelection> = s
                .status
                .files
                .iter()
                .map(|file| (file.path.clone(), file.selection.clone()))
                .collect();
            for file in &mut status.files {
                if let Some(selection) = selections.get(&file.path) {
                    file.selection = selection.clone();
                }
            }
            s.status = status;
            s.branches = branches;
            s.worktrees = worktrees;
            s.commits = commits;
            s.tags = tags;
            s.repo_gitignore_cache = gitignore;
            s.repo_user_name_cache = repo_user_name;
            s.repo_user_email_cache = repo_user_email;
            s.diff_revision = s.diff_revision.wrapping_add(1);
            s.undo_in_flight = false;
            s.stash_in_flight = false;
            if s.foldout == Foldout::Worktrees && s.worktrees.len() <= 1 {
                s.foldout = Foldout::None;
            }
            // A refresh can be the first thing to notice the selected worktree was removed.
            if let Some(active) = s.active_worktree_path.clone()
                && !s.worktrees.iter().any(|worktree| worktree.path == active)
            {
                s.active_worktree_path = None;
            }
            cache_repo_state(s, &repo_path);
            sync_operation_banner(s, tx);
            if s.undo_commit
                .as_ref()
                .is_some_and(|undo| s.status.head_sha.as_deref() != Some(undo.sha.as_str()))
            {
                s.undo_commit = None;
            }
            refresh_changes_selection(s);
            ensure_commit_selection(s);
            true
        }
        BgEvent::WorkingDiffLoaded { path, diff } => {
            if s.viewing_stash || s.active_change_path.as_deref() != Some(path.as_str()) {
                return false;
            }
            s.active_diff = Some(diff);
            s.diff_revision = s.diff_revision.wrapping_add(1);
            true
        }
        BgEvent::CommitDetailsLoaded { details } => {
            let selected = details
                .commits
                .first()
                .is_some_and(|commit| s.selected_commit_shas.contains(&commit.sha));
            if !selected {
                return false;
            }
            let keep = s
                .active_commit_file
                .as_ref()
                .is_some_and(|path| details.files.iter().any(|file| &file.path == path));
            let path = if keep {
                s.active_commit_file.clone()
            } else {
                details.files.first().map(|file| file.path.clone())
            };
            s.commit_details = Some(details);
            s.active_commit_file = path.clone();
            if !keep {
                s.commit_file_diff = None;
            }
            if let Some(path) = &path {
                request_commit_file_diff(s, path);
            }
            true
        }
        BgEvent::CommitFileDiffLoaded { path, diff } => {
            if s.active_commit_file.as_deref() != Some(path.as_str()) {
                return false;
            }
            s.commit_file_diff = Some(diff);
            s.diff_revision = s.diff_revision.wrapping_add(1);
            true
        }
        BgEvent::StashFileDiffLoaded { path, diff } => {
            if !s.viewing_stash || s.active_stash_file.as_deref() != Some(path.as_str()) {
                return false;
            }
            s.active_diff = Some(diff);
            s.diff_revision = s.diff_revision.wrapping_add(1);
            true
        }
        BgEvent::MoreCommitsLoaded { commits } => {
            let mut appended = false;
            for commit in commits {
                if s.commits.iter().any(|existing| existing.sha == commit.sha) {
                    continue;
                }
                s.commits.push(commit);
                appended = true;
            }
            appended
        }
        BgEvent::SearchCommitsLoaded { commits } => {
            s.commits = commits;
            ensure_commit_selection(s);
            true
        }
        BgEvent::BranchCompareLoaded { compare } => {
            s.compare_data = Some(compare);
            true
        }
        BgEvent::MergePreviewLoaded { preview } => {
            s.merge_preview = Some(preview);
            true
        }
        BgEvent::CommitCreated { undo } => {
            s.undo_commit = Some(undo);
            s.commit_summary.clear();
            s.commit_description.clear();
            s.amend_mode = false;
            true
        }
        BgEvent::Progress(progress) => {
            if s.progress == progress {
                return false;
            }
            s.progress = progress;
            true
        }
        BgEvent::RepoAdded(repo) => {
            let id = repo.id.clone();
            match s
                .store
                .repositories
                .iter_mut()
                .find(|existing| existing.id == id)
            {
                Some(existing) => {
                    // Re-inspecting a repository must not forget preferences only the user sets.
                    let alias = existing.alias.clone();
                    let fork_behavior = existing.fork_behavior;
                    *existing = repo;
                    existing.alias = alias;
                    existing.fork_behavior = fork_behavior;
                    s.save_prefs();
                }
                None => {
                    s.store.repositories.push(repo);
                    s.select_repository(id);
                }
            }
            true
        }
        BgEvent::AccountDiscovered(account) => {
            match s
                .store
                .accounts
                .iter_mut()
                .find(|existing| existing.id == account.id)
            {
                Some(existing) => *existing = account,
                None => s.store.accounts.push(account),
            }
            s.save_prefs();
            true
        }
        BgEvent::RemoteReposLoaded(repos) => {
            s.remote_repos = repos;
            true
        }
        BgEvent::PullRequestsLoaded(pulls) => {
            s.pull_requests = pulls;
            true
        }
        BgEvent::CheckRunsLoaded { sha, runs } => {
            let status = check_rollup(&runs);
            let mut updated = false;
            for pull in s
                .pull_requests
                .iter_mut()
                .filter(|pull| pull.head_sha == sha)
            {
                pull.ci_status = status;
                pull.checks = runs.clone();
                updated = true;
            }
            updated
        }
        BgEvent::AutocompleteLoaded(items) => {
            s.autocomplete_items = items;
            true
        }
        BgEvent::ActionSucceeded { message, refresh } => {
            s.undo_in_flight = false;
            s.stash_in_flight = false;
            if !message.is_empty() {
                s.push_toast(message.clone(), false);
                tx.animated();
            }
            if matches!(s.banner, Banner::PushRejected { .. })
                && (message == PUSH_SUCCEEDED || message == PULL_SUCCEEDED)
            {
                s.banner = Banner::None;
                tx.animated();
            }
            if refresh {
                s.request_refresh();
            }
            true
        }
        BgEvent::ActionFailed {
            message,
            push_rejected,
        } => {
            s.undo_in_flight = false;
            s.stash_in_flight = false;
            if push_rejected {
                let branch = s.current_branch_name().to_string();
                s.banner = Banner::PushRejected { branch };
            } else {
                s.push_toast(message, true);
            }
            tx.animated();
            true
        }
        BgEvent::FsChanged { repo_path } => {
            if s.active_repo_path().as_deref() == Some(repo_path.as_path()) {
                s.request_refresh();
            }
            false
        }
    }
}

/// Ask the worker for a periodic fetch once the configured interval has elapsed. The browser's
/// demo repository has no remote to fetch from.
fn auto_fetch(s: &mut AppState, t: f64) {
    let enabled = s.store.prefs.background_fetch_enabled;
    let interval = s.store.prefs.background_fetch_interval_secs;
    if !enabled || interval == 0 || s.fixture_mode || s.bg_tx.is_none() || cfg!(target_arch = "wasm32") {
        return;
    }
    if t - s.last_auto_fetch_secs < interval as f64 {
        return;
    }
    let Some(repo_path) = s.active_repo_path() else {
        return;
    };
    s.last_auto_fetch_secs = t;
    s.send_bg(BgCommand::Fetch { repo_path });
}

/// Keep the Changes tab pointed at a file that still exists and reload its diff.
fn refresh_changes_selection(s: &mut AppState) {
    s.selected_change_paths
        .retain(|path| s.status.files.iter().any(|file| &file.path == path));
    if s.viewing_stash {
        return;
    }
    let path = s
        .active_change_path
        .clone()
        .filter(|path| s.status.files.iter().any(|file| &file.path == path))
        .or_else(|| s.status.files.first().map(|file| file.path.clone()));
    if s.active_change_path.as_deref() != path.as_deref()
        && let Some(path) = &path
    {
        s.selected_change_paths.insert(path.clone());
    }
    s.active_change_path = path.clone();
    match path {
        Some(path) => request_working_diff(s, &path),
        None => s.active_diff = None,
    }
}

/// Keep a commit selected, loading its details when the current one left the history.
fn ensure_commit_selection(s: &mut AppState) {
    let selected = s
        .selected_commit_shas
        .first()
        .is_some_and(|sha| s.commits.iter().any(|commit| &commit.sha == sha));
    if selected {
        return;
    }
    s.selected_commit_shas.clear();
    s.commit_details = None;
    s.active_commit_file = None;
    s.commit_file_diff = None;
    if let Some(sha) = s.commits.first().map(|commit| commit.sha.clone()) {
        s.select_commit(sha, false, false);
    }
}

/// Store the snapshot's branch and dirtiness on the repository the list foldout shows.
fn cache_repo_state(s: &mut AppState, repo_path: &Path) {
    let branch = s.status.current_branch.clone().unwrap_or_default();
    let ahead = s.status.ahead_behind.ahead;
    let behind = s.status.ahead_behind.behind;
    let dirty = !s.status.files.is_empty();
    let index = s
        .store
        .repositories
        .iter()
        .position(|repo| repo.path == repo_path)
        .or_else(|| {
            let selected = s.store.selected_repo_id.as_ref()?;
            s.store
                .repositories
                .iter()
                .position(|repo| &repo.id == selected)
        });
    let Some(index) = index else {
        return;
    };
    let repo = &mut s.store.repositories[index];
    repo.cached_dirty = dirty;
    repo.cached_branch = branch;
    repo.cached_ahead = ahead;
    repo.cached_behind = behind;
}

/// Mirror an in-progress merge, rebase, cherry-pick or revert into the top banner.
fn sync_operation_banner(s: &mut AppState, tx: &mut Tx) {
    let banner = match &s.status.operation {
        RepoOperationState::None | RepoOperationState::Bisecting => None,
        RepoOperationState::Merging { conflicts, .. } => {
            Some(operation_banner("Merge", "committing the merge", conflicts))
        }
        RepoOperationState::Rebasing { conflicts, .. } => Some(operation_banner(
            "Rebase",
            "continuing the rebase",
            conflicts,
        )),
        RepoOperationState::CherryPicking { conflicts, .. } => Some(operation_banner(
            "Cherry-pick",
            "continuing the cherry-pick",
            conflicts,
        )),
        RepoOperationState::Reverting { conflicts, .. } => Some(operation_banner(
            "Revert",
            "continuing the revert",
            conflicts,
        )),
    };
    match banner {
        Some(banner) => {
            if s.banner != banner {
                s.banner = banner;
                tx.animated();
            }
        }
        None => {
            if matches!(s.banner, Banner::OperationInProgress { .. }) {
                s.banner = Banner::None;
                tx.animated();
            }
        }
    }
}

/// Banner describing an in-progress operation and how many files still conflict.
fn operation_banner(title: &str, action: &str, conflicts: &[ConflictFile]) -> Banner {
    let count = conflicts.len();
    let subtitle = if count == 0 {
        "No conflicted files.".to_string()
    } else {
        format!(
            "Resolve {count} conflicted file{} before {action}.",
            if count == 1 { "" } else { "s" }
        )
    };
    Banner::OperationInProgress {
        title: format!("{title} in progress"),
        subtitle,
        conflict_count: count,
    }
}

/// Worst conclusion across a commit's check runs, mirroring the API rollup.
fn check_rollup(runs: &[CheckRun]) -> Option<CheckStatus> {
    runs.iter()
        .map(|run| run.status)
        .max_by_key(|status| match *status {
            CheckStatus::Success => 0,
            CheckStatus::Skipped => 1,
            CheckStatus::Neutral => 2,
            CheckStatus::Cancelled => 3,
            CheckStatus::Pending => 4,
            CheckStatus::Failure => 5,
        })
}

/// Ask the worker for the diff of the file the Changes pane shows.
fn request_working_diff(s: &AppState, path: &str) {
    let Some(repo_path) = s.active_repo_path() else {
        return;
    };
    let Some(file) = s
        .status
        .files
        .iter()
        .find(|file| file.path == path)
        .cloned()
    else {
        return;
    };
    s.send_bg(BgCommand::LoadWorkingDiff {
        repo_path,
        file,
        hide_whitespace: s.store.prefs.hide_whitespace_changes,
        context_lines: s.diff_context_lines,
        force_large: s.force_large_paths.contains(path),
    });
}

/// Ask the worker for the diff of the file the commit detail pane shows.
fn request_commit_file_diff(s: &AppState, path: &str) {
    let Some(repo_path) = s.active_repo_path() else {
        return;
    };
    let Some(details) = s.commit_details.as_ref() else {
        return;
    };
    let Some(file) = details.files.iter().find(|file| file.path == path).cloned() else {
        return;
    };
    s.send_bg(BgCommand::LoadCommitFileDiff {
        repo_path,
        commit_shas: details
            .commits
            .iter()
            .map(|commit| commit.sha.clone())
            .collect(),
        file,
        hide_whitespace: s.store.prefs.hide_whitespace_history,
        context_lines: s.diff_context_lines,
        force_large: false,
    });
}

/// The worker thread's main loop: one command at a time plus debounced watch events.
#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(cmd_rx: Receiver<BgCommand>, event_tx: Sender<BgEvent>, waker: Waker) {
    let events = Events {
        tx: event_tx,
        waker,
    };
    let (signal_tx, signal_rx) = mpsc::channel::<()>();
    let mut watched: Option<WatchedRepo> = None;

    loop {
        let command = if watched.is_some() {
            match cmd_rx.recv_timeout(FS_TICK) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            cmd_rx.recv().ok()
        };

        if let Some(command) = command {
            run_command(command, &events, &mut watched, &signal_tx);
        }

        let mut notified = false;
        while signal_rx.try_recv().is_ok() {
            notified = true;
        }
        if let Some(watched) = watched.as_mut() {
            if notified {
                watched.dirty = true;
                watched.last_event = Instant::now();
            }
            if watched.settled() {
                events.send(BgEvent::FsChanged {
                    repo_path: watched.path.clone(),
                });
            }
        }
    }
}

/// Execute one command, emitting the events it produces.
#[cfg(not(target_arch = "wasm32"))]
fn run_command(
    cmd: BgCommand,
    events: &Events,
    watched: &mut Option<WatchedRepo>,
    signals: &Sender<()>,
) {
    match cmd {
        BgCommand::BootstrapApp { initial_path } => {
            let mut store = persist::load_store();
            let editors = persist::detect_external_editors();
            let shells = persist::detect_external_shells();
            if let Some(p) = initial_path
                && p.exists()
                && let Ok(repo) = remote_ops::inspect_local_repository(&p)
            {
                let id = repo.id.clone();
                if !store.repositories.iter().any(|r| r.id == id) {
                    store.repositories.insert(0, repo);
                }
                if store.selected_repo_id.is_none() || !rune::extra_args().is_empty() {
                    store.selected_repo_id = Some(id);
                }
            }
            events.send(BgEvent::AppBootstrapped {
                store,
                editors,
                shells,
            });
        }
        BgCommand::RefreshRepo {
            repo_path,
            default_branch,
        } => match refresh_event(&repo_path, &default_branch) {
            Ok(event) => events.send(event),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::LoadWorkingDiff {
            repo_path,
            file,
            hide_whitespace,
            context_lines,
            force_large,
        } => {
            let path = file.path.clone();
            match diff::read_working_tree_diff(
                &repo_path,
                &file,
                hide_whitespace,
                context_lines,
                force_large,
            ) {
                Ok(diff) => events.send(BgEvent::WorkingDiffLoaded { path, diff }),
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::LoadCommitDetails { repo_path, commits } => {
            match history::read_commit_details(&repo_path, &commits) {
                Ok(details) => events.send(BgEvent::CommitDetailsLoaded { details }),
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::LoadCommitFileDiff {
            repo_path,
            commit_shas,
            file,
            hide_whitespace,
            context_lines,
            force_large,
        } => {
            let path = file.path.clone();
            match diff::read_commit_file_diff(
                &repo_path,
                &commit_shas,
                &file,
                hide_whitespace,
                context_lines,
                force_large,
            ) {
                Ok(diff) => events.send(BgEvent::CommitFileDiffLoaded { path, diff }),
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::LoadStashFileDiff {
            repo_path,
            stash_ref,
            file,
            hide_whitespace,
        } => {
            let path = file.path.clone();
            match diff::read_stash_file_diff(&repo_path, &stash_ref, &file, hide_whitespace) {
                Ok(diff) => events.send(BgEvent::StashFileDiffLoaded { path, diff }),
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::LoadMoreCommits {
            repo_path,
            skip,
            search_query,
        } => match history::read_commits(
            &repo_path,
            None,
            skip,
            COMMIT_PAGE,
            search_query.as_deref(),
        ) {
            Ok(commits) => events.send(BgEvent::MoreCommitsLoaded { commits }),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::SearchCommits { repo_path, query } => {
            match history::read_commits(&repo_path, None, 0, COMMIT_PAGE, Some(&query)) {
                Ok(commits) => events.send(BgEvent::SearchCommitsLoaded { commits }),
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::CompareBranch {
            repo_path,
            base_branch,
        } => match history::compare_branch(&repo_path, &base_branch, COMMIT_PAGE) {
            Ok(compare) => events.send(BgEvent::BranchCompareLoaded { compare }),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::CreateCommit { repo_path, req } => {
            match commit_ops::create_commit(&repo_path, &req) {
                Ok(undo) => {
                    events.send(BgEvent::CommitCreated { undo });
                    events.send(BgEvent::ActionSucceeded {
                        message: "Committed changes".to_string(),
                        refresh: true,
                    });
                }
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::UndoLastCommit { repo_path } => {
            report(events, commit_ops::undo_last_commit(&repo_path), "");
        }
        BgCommand::RevertCommit { repo_path, sha } => {
            report(
                events,
                commit_ops::revert_commit(&repo_path, &sha),
                "Reverted commit",
            );
        }
        BgCommand::ResetToCommit {
            repo_path,
            sha,
            mode,
        } => {
            report(
                events,
                commit_ops::reset_to_commit(&repo_path, &sha, mode),
                "Reset to commit",
            );
        }
        BgCommand::CheckoutCommit { repo_path, sha } => {
            report(
                events,
                commit_ops::checkout_commit(&repo_path, &sha),
                "Checked out commit",
            );
        }
        BgCommand::CherryPick {
            repo_path,
            target_branch,
            shas,
        } => {
            report(
                events,
                commit_ops::cherry_pick_commits(&repo_path, &target_branch, &shas),
                "Cherry-picked commits",
            );
        }
        BgCommand::SquashCommits {
            repo_path,
            target_sha,
            source_shas,
            summary,
            description,
        } => {
            report(
                events,
                commit_ops::squash_commits(
                    &repo_path,
                    &target_sha,
                    &source_shas,
                    &summary,
                    &description,
                ),
                "Squashed commits",
            );
        }
        BgCommand::ReorderCommits {
            repo_path,
            moved_shas,
            before_sha,
        } => {
            report(
                events,
                commit_ops::reorder_commits(&repo_path, &moved_shas, before_sha.as_deref()),
                "Reordered commits",
            );
        }
        BgCommand::CreateBranch {
            repo_path,
            name,
            start_point,
        } => {
            report(
                events,
                branch_ops::create_branch(&repo_path, &name, start_point.as_deref()),
                "Created branch",
            );
        }
        BgCommand::SwitchBranch {
            repo_path,
            name,
            is_remote,
            stash_first,
        } => {
            report(
                events,
                branch_ops::switch_branch(&repo_path, &name, is_remote, stash_first),
                "Switched branch",
            );
        }
        BgCommand::RenameBranch {
            repo_path,
            old_name,
            new_name,
        } => {
            report(
                events,
                branch_ops::rename_branch(&repo_path, &old_name, &new_name),
                "Renamed branch",
            );
        }
        BgCommand::DeleteBranch {
            repo_path,
            name,
            force,
            delete_remote,
        } => {
            report(
                events,
                branch_ops::delete_branch(&repo_path, &name, force, delete_remote),
                "Deleted branch",
            );
        }
        BgCommand::PreviewMerge {
            repo_path,
            source_branch,
        } => match branch_ops::preview_merge(&repo_path, &source_branch) {
            Ok(preview) => events.send(BgEvent::MergePreviewLoaded { preview }),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::MergeBranch {
            repo_path,
            source_branch,
            squash,
        } => {
            report(
                events,
                branch_ops::merge_branch(&repo_path, &source_branch, squash),
                "Merged branch",
            );
        }
        BgCommand::RebaseBranch {
            repo_path,
            base_branch,
        } => {
            report(
                events,
                branch_ops::rebase_branch(&repo_path, &base_branch),
                "Rebased branch",
            );
        }
        BgCommand::ContinueOp { repo_path, op } => {
            let result = stage_resolved_conflicts(&repo_path)
                .and_then(|()| branch_ops::continue_operation(&repo_path, &op));
            report(events, result, "");
        }
        BgCommand::AbortOp { repo_path, op } => {
            report(events, branch_ops::abort_operation(&repo_path, &op), "");
        }
        BgCommand::ResolveConflict {
            repo_path,
            path,
            use_theirs,
        } => {
            report(
                events,
                branch_ops::resolve_conflict_side(&repo_path, &path, use_theirs),
                "",
            );
        }
        BgCommand::DiscardFiles {
            repo_path,
            files,
            permanently,
        } => {
            report(
                events,
                commit_ops::discard_files(&repo_path, &files, permanently),
                "Discarded changes",
            );
        }
        BgCommand::DiscardSelectedLines {
            repo_path,
            file,
            selection,
        } => {
            report(
                events,
                commit_ops::discard_selected_lines(&repo_path, &file, &selection),
                "Discarded selected lines",
            );
        }
        BgCommand::DiscardAll { repo_path } => {
            report(
                events,
                commit_ops::discard_all_changes(&repo_path),
                "Discarded all changes",
            );
        }
        BgCommand::CheckoutPullRequest {
            repo_path,
            number,
            head_ref,
            head_sha,
            head_repo_clone_url,
        } => {
            report(
                events,
                branch_ops::checkout_pull_request(
                    &repo_path,
                    number,
                    &head_ref,
                    &head_sha,
                    head_repo_clone_url.as_deref(),
                ),
                "Checked out pull request",
            );
        }
        BgCommand::IgnorePattern { repo_path, pattern } => {
            report(
                events,
                commit_ops::ignore_pattern(&repo_path, &pattern),
                "Updated .gitignore",
            );
        }
        BgCommand::StashAll {
            repo_path,
            branch_name,
        } => {
            report(
                events,
                commit_ops::stash_all_changes(&repo_path, &branch_name),
                "Stashed changes",
            );
        }
        BgCommand::RestoreStash {
            repo_path,
            index,
            drop_after,
        } => {
            report(
                events,
                commit_ops::restore_stash(&repo_path, index, drop_after),
                "Restored stash",
            );
        }
        BgCommand::DropStash { repo_path, index } => {
            report(
                events,
                commit_ops::drop_stash(&repo_path, index),
                "Deleted stash",
            );
        }
        BgCommand::CreateTag {
            repo_path,
            name,
            target_sha,
            message,
        } => {
            report(
                events,
                commit_ops::create_tag(&repo_path, &name, &target_sha, message.as_deref()),
                "Created tag",
            );
        }
        BgCommand::DeleteTag {
            repo_path,
            name,
            delete_remote,
        } => {
            report(
                events,
                commit_ops::delete_tag(&repo_path, &name, delete_remote),
                "Deleted tag",
            );
        }
        BgCommand::CreateWorktree {
            repo_path,
            target_path,
            branch_name,
            create_new_branch,
            start_point,
        } => {
            report(
                events,
                branch_ops::create_worktree(
                    &repo_path,
                    &target_path,
                    &branch_name,
                    create_new_branch,
                    start_point.as_deref(),
                ),
                "Created worktree",
            );
        }
        BgCommand::RenameWorktree {
            repo_path,
            old_path,
            new_name,
        } => {
            let run_path = worktree_command_path(&repo_path, &old_path);
            report(
                events,
                branch_ops::rename_worktree(&run_path, &old_path, &new_name),
                "Renamed worktree",
            );
        }
        BgCommand::DeleteWorktree {
            repo_path,
            path,
            force,
        } => {
            let run_path = worktree_command_path(&repo_path, &path);
            report(
                events,
                branch_ops::delete_worktree(&run_path, &path, force),
                "Removed worktree",
            );
        }
        BgCommand::ToggleLockWorktree {
            repo_path,
            path,
            lock,
        } => {
            let message = if lock {
                "Locked worktree"
            } else {
                "Unlocked worktree"
            };
            report(
                events,
                branch_ops::set_worktree_locked(&repo_path, &path, lock, None),
                message,
            );
        }
        BgCommand::Fetch { repo_path } => {
            let result = run_with_progress(events, |progress| {
                remote_ops::fetch(&repo_path, true, progress)
            });
            report(events, result, "");
        }
        BgCommand::Pull { repo_path, rebase } => {
            let result = run_with_progress(events, |progress| {
                remote_ops::pull(&repo_path, rebase, progress)
            });
            report(events, result, PULL_SUCCEEDED);
        }
        BgCommand::Push {
            repo_path,
            branch,
            set_upstream,
            force_with_lease,
        } => {
            let result = run_with_progress(events, |progress| {
                remote_ops::push(
                    &repo_path,
                    &branch,
                    set_upstream,
                    force_with_lease,
                    false,
                    progress,
                )
            });
            report(events, result, PUSH_SUCCEEDED);
        }
        BgCommand::CloneRepo {
            url,
            destination,
            token,
        } => {
            let result = run_with_progress(events, |progress| {
                remote_ops::clone_repository(&url, &destination, token.as_deref(), progress)
            });
            match result {
                Ok(repo) => {
                    events.send(BgEvent::RepoAdded(repo));
                    events.send(BgEvent::ActionSucceeded {
                        message: "Cloned repository".to_string(),
                        refresh: false,
                    });
                }
                Err(err) => events.send(failure(&err)),
            }
        }
        BgCommand::InitRepo { opts } => match remote_ops::init_repository(&opts) {
            Ok(repo) => {
                events.send(BgEvent::RepoAdded(repo));
                events.send(BgEvent::ActionSucceeded {
                    message: "Created repository".to_string(),
                    refresh: false,
                });
            }
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::AddLocalRepo { path } => match remote_ops::inspect_local_repository(&path) {
            Ok(repo) => events.send(BgEvent::RepoAdded(repo)),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::PublishRepo {
            account,
            repo_path,
            opts,
        } => match github::publish_repository(&account, &repo_path, &opts) {
            Ok(_url) => {
                if let Ok(repo) = remote_ops::inspect_local_repository(&repo_path) {
                    events.send(BgEvent::RepoAdded(repo));
                }
                events.send(BgEvent::ActionSucceeded {
                    message: "Published repository".to_string(),
                    refresh: false,
                });
            }
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::SaveRepoSettings {
            repo_path,
            remote_url,
            gitignore,
            user_name,
            user_email,
        } => {
            report(
                events,
                save_repo_settings(&repo_path, &remote_url, &gitignore, &user_name, &user_email),
                "",
            );
        }
        BgCommand::DiscoverGitHubAccount => {
            if let Some(account) = github::discover_gh_cli_account() {
                events.send(BgEvent::AccountDiscovered(account));
            }
        }
        BgCommand::AuthenticateAccount {
            endpoint,
            token,
            is_enterprise,
        } => match github::authenticate_token(&endpoint, &token, is_enterprise) {
            Ok(account) => events.send(BgEvent::AccountDiscovered(account)),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::FetchRemoteRepos { account } => match github::list_user_repos(&account) {
            Ok(repos) => events.send(BgEvent::RemoteReposLoaded(repos)),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::FetchPullRequests {
            account,
            owner,
            repo,
        } => {
            // Metadata refreshes run in the background; a failure must not toast over the user.
            if let Ok(pulls) = github::list_pull_requests(&account, &owner, &repo) {
                events.send(BgEvent::PullRequestsLoaded(pulls));
            }
        }
        BgCommand::FetchCheckRuns {
            account,
            owner,
            repo,
            sha,
        } => match github::list_check_runs(&account, &owner, &repo, &sha) {
            Ok(runs) => events.send(BgEvent::CheckRunsLoaded { sha, runs }),
            Err(err) => events.send(failure(&err)),
        },
        BgCommand::RerunWorkflow {
            account,
            owner,
            repo,
            run_id,
            failed_only,
        } => {
            report(
                events,
                github::rerun_workflow(&account, &owner, &repo, run_id, failed_only),
                "Re-ran workflow",
            );
        }
        BgCommand::FetchAutocomplete {
            account,
            owner,
            repo,
        } => {
            if let Ok(items) = github::fetch_autocomplete_items(&account, &owner, &repo) {
                events.send(BgEvent::AutocompleteLoaded(items));
            }
        }
        BgCommand::WatchRepo { repo_path } => {
            let already_watching = watched
                .as_ref()
                .is_some_and(|current| current.path == repo_path);
            if !already_watching {
                *watched = WatchedRepo::start(repo_path, signals.clone());
            }
        }
    }
}

/// Read everything the Changes and History panes need for one repository snapshot.
#[cfg(not(target_arch = "wasm32"))]
fn refresh_event(repo_path: &Path, default_branch: &str) -> Result<BgEvent> {
    Ok(BgEvent::RepoRefreshed {
        repo_path: repo_path.to_path_buf(),
        status: status::read_status(repo_path)?,
        branches: branch_ops::list_branches(repo_path, default_branch)?,
        worktrees: branch_ops::list_worktrees(repo_path)?,
        commits: history::read_commits(repo_path, None, 0, COMMIT_PAGE, None)?,
        tags: commit_ops::list_tags(repo_path)?,
        gitignore: remote_ops::read_gitignore(repo_path),
        repo_user_name: git_exec::get_config(Some(repo_path), "user.name").unwrap_or_default(),
        repo_user_email: git_exec::get_config(Some(repo_path), "user.email").unwrap_or_default(),
    })
}

/// Apply the Repository Settings dialog: origin URL, `.gitignore` and repository identity.
#[cfg(not(target_arch = "wasm32"))]
fn save_repo_settings(
    repo_path: &Path,
    remote_url: &str,
    gitignore: &str,
    user_name: &str,
    user_email: &str,
) -> Result<()> {
    if !remote_url.trim().is_empty() {
        remote_ops::set_origin_url(repo_path, remote_url.trim())?;
    }
    remote_ops::write_gitignore(repo_path, gitignore)?;
    if !user_name.trim().is_empty() {
        git_exec::set_config(Some(repo_path), "user.name", user_name.trim())?;
    }
    if !user_email.trim().is_empty() {
        git_exec::set_config(Some(repo_path), "user.email", user_email.trim())?;
    }
    Ok(())
}

/// Stage conflicted files already resolved in an editor; `--continue` refuses unstaged work.
#[cfg(not(target_arch = "wasm32"))]
fn stage_resolved_conflicts(repo_path: &Path) -> Result<()> {
    let status = status::read_status(repo_path)?;
    for file in status
        .files
        .iter()
        .filter(|file| file.status == FileStatusKind::Conflicted && file.conflict_markers == 0)
    {
        git_exec::run_git(
            repo_path,
            &["add", "--", &file.path],
            git_exec::DEFAULT_TIMEOUT,
        )?;
    }
    Ok(())
}

/// Directory a worktree delete or move runs from: the main worktree when it targets the checkout
/// we are in, since git cannot remove or move the directory its own process runs in.
#[cfg(not(target_arch = "wasm32"))]
fn worktree_command_path(repo_path: &Path, target: &Path) -> PathBuf {
    if repo_path != target {
        return repo_path.to_path_buf();
    }
    branch_ops::list_worktrees(repo_path)
        .ok()
        .and_then(|worktrees| worktrees.into_iter().find(|worktree| worktree.is_main))
        .map(|worktree| worktree.path)
        .unwrap_or_else(|| repo_path.to_path_buf())
}

/// Send the outcome of a command that only reports success or failure.
#[cfg(not(target_arch = "wasm32"))]
fn report<T>(events: &Events, result: Result<T>, message: &str) {
    match result {
        Ok(_) => events.send(BgEvent::ActionSucceeded {
            message: message.to_string(),
            refresh: true,
        }),
        Err(err) => events.send(failure(&err)),
    }
}

/// Map a core error to the failure event the UI understands.
#[cfg(not(target_arch = "wasm32"))]
fn failure(err: &GitError) -> BgEvent {
    BgEvent::ActionFailed {
        message: err.to_string(),
        push_rejected: matches!(err, GitError::PushRejectedNeedsPull { .. }),
    }
}

/// Run a network operation, streaming its progress into the UI until it ends.
#[cfg(not(target_arch = "wasm32"))]
fn run_with_progress<T>(
    events: &Events,
    run: impl FnOnce(&mut dyn FnMut(GitProgress)) -> Result<T>,
) -> Result<T> {
    let mut progress = |progress: GitProgress| events.send(BgEvent::Progress(Some(progress)));
    let result = run(&mut progress);
    events.send(BgEvent::Progress(None));
    result
}

/// Events on the way to the UI thread; every send wakes a resting app.
#[cfg(not(target_arch = "wasm32"))]
struct Events {
    tx: Sender<BgEvent>,
    waker: Waker,
}

#[cfg(not(target_arch = "wasm32"))]
impl Events {
    fn send(&self, event: BgEvent) {
        if self.tx.send(event).is_ok() {
            (self.waker)();
        }
    }
}

/// The repository currently being watched, with its debounce window.
#[cfg(not(target_arch = "wasm32"))]
struct WatchedRepo {
    path: PathBuf,
    /// Kept alive for as long as the repository is watched.
    _watcher: RecommendedWatcher,
    dirty: bool,
    last_event: Instant,
}

#[cfg(not(target_arch = "wasm32"))]
impl WatchedRepo {
    /// Start watching `path`, ignoring churn that cannot change what the UI shows.
    fn start(path: PathBuf, signals: Sender<()>) -> Option<Self> {
        let handler = move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else {
                return;
            };
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            if !event.paths.is_empty() && event.paths.iter().all(|path| is_ignored_path(path)) {
                return;
            }
            // The worker ignores signals once its receiver is gone.
            _ = signals.send(());
        };
        let mut watcher = match notify::recommended_watcher(handler) {
            Ok(watcher) => watcher,
            Err(err) => {
                tracing::warn!(%err, "failed to create filesystem watcher");
                return None;
            }
        };
        if let Err(err) = watcher.watch(&path, RecursiveMode::Recursive) {
            tracing::warn!(%err, path = %path.display(), "failed to watch repository");
            return None;
        }
        Some(Self {
            path,
            _watcher: watcher,
            dirty: false,
            last_event: Instant::now(),
        })
    }

    /// True once the changes have been quiet for the debounce window.
    fn settled(&mut self) -> bool {
        if !self.dirty || self.last_event.elapsed() < FS_DEBOUNCE {
            return false;
        }
        self.dirty = false;
        true
    }
}

/// Paths that never change what the UI shows: build output, dependencies, loose objects and
/// the index git rewrites on every status (which would otherwise refresh in a loop).
#[cfg(not(target_arch = "wasm32"))]
fn is_ignored_path(path: &Path) -> bool {
    let mut in_git_dir = false;
    for component in path.components() {
        let part = component.as_os_str();
        if part == "target" || part == "node_modules" {
            return true;
        }
        if part == ".git" {
            in_git_dir = true;
        } else if in_git_dir && (part == "objects" || part == "index" || part == "index.lock") {
            return true;
        }
    }
    false
}
