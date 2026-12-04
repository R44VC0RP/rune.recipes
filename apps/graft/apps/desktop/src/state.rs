//! Complete application state, UI modal/foldout/banner state machines,
//! background worker command/event channels, and built-in demo fixtures for headless verification.

use std::collections::BTreeSet;

#[cfg(not(target_arch = "wasm32"))]
pub fn copy_to_clipboard(text: &str) {
    #[cfg(target_os = "macos")]
    let cmd = ("pbcopy", &[][..]);
    #[cfg(target_os = "windows")]
    let cmd = ("clip.exe", &[][..]);
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let cmd = ("wl-copy", &[][..]);

    let spawn_copy = |prog: &str, args: &[&str]| -> bool {
        let Ok(mut child) = std::process::Command::new(prog)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take()
            && let Err(err) = std::io::Write::write_all(&mut stdin, text.as_bytes()) {
                tracing::warn!(%err, "clipboard write failed");
            }
        child.wait().is_ok_and(|st| st.success())
    };

    if !spawn_copy(cmd.0, cmd.1) {
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            if !spawn_copy("xclip", &["-selection", "clipboard"]) {
                _ = spawn_copy("xsel", &["--clipboard", "--input"]);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn open_external_url(url: &str) {
    #[cfg(target_os = "macos")]
    let res = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let res = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let res = std::process::Command::new("xdg-open").arg(url).spawn();

    if let Err(err) = res {
        tracing::warn!(%err, "failed to open url");
    }
}

// In the browser: the page's clipboard, and links the demo repository can't honour said so.
#[cfg(target_arch = "wasm32")]
pub use crate::web::{copy_to_clipboard, open_external_url};

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

use git_core::*;
use rune::TextEdit;

use crate::theme::GitTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Changes,
    History,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Foldout {
    #[default]
    None,
    Repositories,
    Worktrees,
    Branches,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BranchFoldoutTab {
    #[default]
    Branches,
    PullRequests,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompareTab {
    #[default]
    Behind,
    Ahead,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Accounts,
    Integrations,
    Git,
    Appearance,
    Prompts,
    Advanced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoSettingsTab {
    #[default]
    Remote,
    IgnoredFiles,
    GitConfig,
    ForkBehavior,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloneTab {
    #[default]
    GitHubCom,
    Enterprise,
    Url,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeDialogMode {
    #[default]
    Merge,
    SquashAndMerge,
    Rebase,
}

/// Active modal dialog (mirrors GitHub Desktop popup stack).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dialog {
    None,
    CloneRepository {
        tab: CloneTab,
        selected_url: Option<String>,
    },
    CreateRepository {
        init_readme: bool,
        gitignore_idx: usize,
        license_idx: usize,
    },
    AddLocalRepository,
    PublishRepository {
        private: bool,
    },
    CreateBranch {
        from_commit: Option<String>,
        use_default_branch: bool,
    },
    RenameBranch {
        old_name: String,
    },
    DeleteBranch {
        branch_name: String,
        delete_remote: bool,
    },
    MergeOrRebase {
        mode: MergeDialogMode,
        selected_branch: Option<String>,
    },
    MergeConflicts,
    SwitchBranchDirty {
        target_branch: String,
        is_remote: bool,
        leave_on_current: bool,
    },
    SquashCommits {
        target_sha: String,
        source_shas: Vec<String>,
    },
    CherryPick {
        shas: Vec<String>,
        target_branch: Option<String>,
    },
    CreateWorktree {
        repo_id: Option<RepoId>,
        create_new_branch: bool,
    },
    RenameWorktree {
        old_path: PathBuf,
        old_name: String,
    },
    DeleteWorktree {
        path: PathBuf,
        name: String,
        force: bool,
    },
    CreateTag {
        target_sha: String,
    },
    DiscardChanges {
        paths: Vec<String>,
        discard_all: bool,
    },
    ConfirmRemoveRepo {
        repo_id: RepoId,
        name: String,
    },
    ConfirmDiscardStash {
        index: usize,
        branch: String,
    },
    ForcePushConfirm {
        branch: String,
    },
    ResetConfirm {
        sha: String,
        short_sha: String,
        summary: String,
        mode: ResetMode,
    },
    RepoAlias {
        repo_id: RepoId,
    },
    RepositorySettings {
        tab: RepoSettingsTab,
    },
    Preferences {
        tab: SettingsTab,
    },
    PrChecks {
        pr_number: u64,
    },
    KeyboardShortcuts,
    About,
}

/// Top-level banner shown below the toolbar (conflict in progress, push rejected, error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Banner {
    None,
    OperationInProgress {
        title: String,
        subtitle: String,
        conflict_count: usize,
    },
    PushRejected {
        branch: String,
    },
    #[allow(dead_code)]
    Success {
        message: String,
    },
    #[allow(dead_code)]
    Error {
        message: String,
    },
}

/// Right-click context menu state (rendered via native popup or in-window Rune menu).
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub items: Vec<ContextMenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuAction {
    // Changes file actions
    DiscardFile(String),
    DiscardAllChanges,
    StashAllChanges,
    IgnoreFile(String),
    IgnoreExtension(String),
    OpenFileInEditor(String),
    RevealFile(String),
    CopyFilePath(String),
    CopyRelativePath(String),
    IncludeAllFiles,
    ExcludeAllFiles,
    // Commit actions
    AmendCommit,
    UndoCommit,
    RevertCommit(String),
    ResetCommit(String, ResetMode),
    CheckoutCommit(String),
    CherryPickCommits(Vec<String>),
    SquashSelectedCommits,
    CreateBranchFromCommit(String),
    CreateTagOnCommit(String),
    CopyCommitSha(String),
    ViewCommitOnGitHub(String),
    // Branch actions
    SwitchBranch(String, bool),
    RenameBranch(String),
    DeleteBranch(String),
    MergeBranchIntoCurrent(String),
    RebaseCurrentOnto(String),
    CreateWorktreeForBranch(String),
    // Repo actions
    OpenRepoInEditor(RepoId),
    OpenRepoInShell(RepoId),
    RevealRepo(RepoId),
    RenameRepoAlias(RepoId),
    OpenRepositorySettings(RepoId),
    NewWorktreeForRepo(RepoId),
    RemoveRepo(RepoId),
    DiscardSelectedLines,
    CheckoutPullRequest {
        number: u64,
        head_ref: String,
        head_sha: String,
        head_repo_clone_url: Option<String>,
    },
    // Worktree actions
    OpenWorktreeInEditor(PathBuf),
    OpenWorktreeInShell(PathBuf),
    RevealWorktree(PathBuf),
    RenameWorktree(PathBuf, String),
    ToggleLockWorktree(PathBuf, bool),
    DeleteWorktree(PathBuf, String),
    // Toolbar push/pull dropdown
    FetchOrigin,
    PullOrigin,
    PullRebaseOrigin,
    ForcePushOrigin,
    ViewRepoOnGitHub,
    CreateIssueOnGitHub,
    // Repo foldout Add dropdown
    OpenCloneDialog,
    OpenCreateRepoDialog,
    OpenAddLocalDialog,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuItem {
    Action {
        label: String,
        shortcut: Option<String>,
        danger: bool,
        enabled: bool,
        action: ContextMenuAction,
    },
    Separator,
}

/// Active drag gesture in History (squash/reorder/cherry-pick) or Diff gutter.
#[derive(Clone, Debug, PartialEq)]
pub enum DragState {
    None,
    HistoryCommits {
        shas: Vec<String>,
        anchor_index: usize,
        pointer_x: f32,
        pointer_y: f32,
        /// Target row index if hovering a commit to squash onto.
        hover_squash_index: Option<usize>,
        /// Insertion index between rows if reordering.
        hover_reorder_before: Option<usize>,
        /// True when dragged over the Current Branch toolbar button to cherry-pick.
        hover_branch_target: bool,
    },
    DiffGutterSelect {
        anchor_flat: usize,
        select_value: bool,
    },
}

/// Toast notification in the bottom-right corner.
#[derive(Clone, Debug, PartialEq)]
pub struct ToastNotice {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
    pub expires_at: f64,
}

/// Commands dispatched from UI thread to the background git/GitHub worker thread.
// In the browser the demo repository's worker (`web_git.rs`) answers without every detail a
// command carries (no disk, no network), and nothing there bootstraps from disk.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Debug)]
pub enum BgCommand {
    BootstrapApp { initial_path: Option<PathBuf> },
    RefreshRepo { repo_path: PathBuf, default_branch: String },
    LoadWorkingDiff {
        repo_path: PathBuf,
        file: FileChange,
        hide_whitespace: bool,
        context_lines: u32,
        force_large: bool,
    },
    LoadCommitDetails {
        repo_path: PathBuf,
        commits: Vec<Commit>,
    },
    LoadCommitFileDiff {
        repo_path: PathBuf,
        commit_shas: Vec<String>,
        file: FileChange,
        hide_whitespace: bool,
        context_lines: u32,
        force_large: bool,
    },
    LoadStashFileDiff {
        repo_path: PathBuf,
        stash_ref: String,
        file: FileChange,
        hide_whitespace: bool,
    },
    LoadMoreCommits {
        repo_path: PathBuf,
        skip: usize,
        search_query: Option<String>,
    },
    SearchCommits {
        repo_path: PathBuf,
        query: String,
    },
    CompareBranch {
        repo_path: PathBuf,
        base_branch: String,
    },
    CreateCommit {
        repo_path: PathBuf,
        req: CommitRequest,
    },
    UndoLastCommit { repo_path: PathBuf },
    RevertCommit { repo_path: PathBuf, sha: String },
    ResetToCommit { repo_path: PathBuf, sha: String, mode: ResetMode },
    CheckoutCommit { repo_path: PathBuf, sha: String },
    CherryPick { repo_path: PathBuf, target_branch: String, shas: Vec<String> },
    SquashCommits {
        repo_path: PathBuf,
        target_sha: String,
        source_shas: Vec<String>,
        summary: String,
        description: String,
    },
    ReorderCommits {
        repo_path: PathBuf,
        moved_shas: Vec<String>,
        before_sha: Option<String>,
    },
    CreateBranch { repo_path: PathBuf, name: String, start_point: Option<String> },
    SwitchBranch { repo_path: PathBuf, name: String, is_remote: bool, stash_first: bool },
    RenameBranch { repo_path: PathBuf, old_name: String, new_name: String },
    DeleteBranch { repo_path: PathBuf, name: String, force: bool, delete_remote: bool },
    PreviewMerge { repo_path: PathBuf, source_branch: String },
    MergeBranch { repo_path: PathBuf, source_branch: String, squash: bool },
    RebaseBranch { repo_path: PathBuf, base_branch: String },
    ContinueOp { repo_path: PathBuf, op: RepoOperationState },
    AbortOp { repo_path: PathBuf, op: RepoOperationState },
    ResolveConflict { repo_path: PathBuf, path: String, use_theirs: bool },
    DiscardFiles { repo_path: PathBuf, files: Vec<FileChange>, permanently: bool },
    DiscardSelectedLines { repo_path: PathBuf, file: FileChange, selection: LineSelection },
    DiscardAll { repo_path: PathBuf },
    CheckoutPullRequest {
        repo_path: PathBuf,
        number: u64,
        head_ref: String,
        head_sha: String,
        head_repo_clone_url: Option<String>,
    },
    IgnorePattern { repo_path: PathBuf, pattern: String },
    StashAll { repo_path: PathBuf, branch_name: String },
    RestoreStash { repo_path: PathBuf, index: usize, drop_after: bool },
    DropStash { repo_path: PathBuf, index: usize },
    CreateTag { repo_path: PathBuf, name: String, target_sha: String, message: Option<String> },
    #[allow(dead_code)]
    DeleteTag { repo_path: PathBuf, name: String, delete_remote: bool },
    CreateWorktree {
        repo_path: PathBuf,
        target_path: PathBuf,
        branch_name: String,
        create_new_branch: bool,
        start_point: Option<String>,
    },
    RenameWorktree { repo_path: PathBuf, old_path: PathBuf, new_name: String },
    DeleteWorktree { repo_path: PathBuf, path: PathBuf, force: bool },
    ToggleLockWorktree { repo_path: PathBuf, path: PathBuf, lock: bool },
    Fetch { repo_path: PathBuf },
    Pull { repo_path: PathBuf, rebase: bool },
    Push { repo_path: PathBuf, branch: String, set_upstream: bool, force_with_lease: bool },
    CloneRepo { url: String, destination: PathBuf, token: Option<String> },
    InitRepo { opts: InitRepoOptions },
    AddLocalRepo { path: PathBuf },
    PublishRepo { account: GitAccount, repo_path: PathBuf, opts: PublishRepoOptions },
    SaveRepoSettings {
        repo_path: PathBuf,
        remote_url: String,
        gitignore: String,
        user_name: String,
        user_email: String,
    },
    DiscoverGitHubAccount,
    AuthenticateAccount { endpoint: String, token: String, is_enterprise: bool },
    FetchRemoteRepos { account: GitAccount },
    FetchPullRequests { account: GitAccount, owner: String, repo: String },
    FetchCheckRuns { account: GitAccount, owner: String, repo: String, sha: String },
    RerunWorkflow { account: GitAccount, owner: String, repo: String, run_id: u64, failed_only: bool },
    FetchAutocomplete { account: GitAccount, owner: String, repo: String },
    WatchRepo { repo_path: PathBuf },
}

/// Events sent back from background worker thread to the Rune UI thread.
// The browser's demo worker never bootstraps from disk, reports network progress, discovers a
// `gh` account or watches files.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Debug)]
pub enum BgEvent {
    AppBootstrapped {
        store: PersistedStore,
        editors: Vec<ExternalEditor>,
        shells: Vec<ExternalShell>,
    },
    RepoRefreshed {
        repo_path: PathBuf,
        status: WorkingTreeStatus,
        branches: Vec<Branch>,
        worktrees: Vec<WorktreeInfo>,
        commits: Vec<Commit>,
        tags: Vec<TagInfo>,
        gitignore: String,
        repo_user_name: String,
        repo_user_email: String,
    },
    WorkingDiffLoaded { path: String, diff: FileDiffData },
    CommitDetailsLoaded { details: CommitDetails },
    CommitFileDiffLoaded { path: String, diff: FileDiffData },
    StashFileDiffLoaded { path: String, diff: FileDiffData },
    MoreCommitsLoaded { commits: Vec<Commit> },
    SearchCommitsLoaded { commits: Vec<Commit> },
    BranchCompareLoaded { compare: BranchCompare },
    MergePreviewLoaded { preview: MergeTreePreview },
    CommitCreated { undo: UndoCommitInfo },
    Progress(Option<GitProgress>),
    RepoAdded(Repository),
    AccountDiscovered(GitAccount),
    RemoteReposLoaded(Vec<RemoteRepoInfo>),
    PullRequestsLoaded(Vec<PullRequest>),
    CheckRunsLoaded { sha: String, runs: Vec<CheckRun> },
    AutocompleteLoaded(Vec<AutocompleteItem>),
    ActionSucceeded { message: String, refresh: bool },
    ActionFailed { message: String, push_rejected: bool },
    FsChanged { repo_path: PathBuf },
}

/// Complete mutable application state owned by Rune.
pub struct AppState {
    // Persisted store & detected tools
    pub store: PersistedStore,
    pub editors: Vec<ExternalEditor>,
    pub shells: Vec<ExternalShell>,
    pub system_dark: bool,

    // Active repository live data
    pub active_worktree_path: Option<PathBuf>,
    pub status: WorkingTreeStatus,
    pub branches: Vec<Branch>,
    pub worktrees: Vec<WorktreeInfo>,
    pub commits: Vec<Commit>,
    pub tags: Vec<TagInfo>,
    pub pull_requests: Vec<PullRequest>,
    pub remote_repos: Vec<RemoteRepoInfo>,
    pub autocomplete_items: Vec<AutocompleteItem>,

    // Selection & Diff state
    pub active_tab: SidebarTab,
    pub tab_direction: i8,
    pub selected_change_paths: BTreeSet<String>,
    pub active_change_path: Option<String>,
    pub viewing_stash: bool,
    pub active_stash_file: Option<String>,
    pub active_diff: Option<FileDiffData>,
    pub diff_context_lines: u32,
    pub diff_revision: u64,
    pub force_large_paths: BTreeSet<String>,
    pub diff_options_open: bool,
    pub undo_in_flight: bool,
    pub stash_in_flight: bool,
    pub history_search_active: Option<String>,
    pub repo_generation: u64,
    pub image_diff_mode: ImageDiffMode,
    pub image_swipe_fraction: f32,
    pub image_onion_opacity: f32,

    // History state
    pub selected_commit_shas: Vec<String>,
    pub commit_details: Option<CommitDetails>,
    pub active_commit_file: Option<String>,
    pub commit_file_diff: Option<FileDiffData>,
    pub compare_mode: bool,
    pub compare_tab: CompareTab,
    pub compare_data: Option<BranchCompare>,
    pub commit_summary_expanded: bool,

    // Commit composer state
    pub commit_summary: TextEdit,
    pub commit_description: TextEdit,
    pub amend_mode: bool,
    pub show_co_authors: bool,
    pub co_authors_input: TextEdit,
    pub co_authors: Vec<CoAuthor>,
    pub undo_commit: Option<UndoCommitInfo>,

    // Filters & modal form TextEdits
    pub show_changes_filter: bool,
    pub changes_filter: TextEdit,
    pub history_filter: TextEdit,
    pub repo_filter: TextEdit,
    pub branch_filter: TextEdit,
    pub worktree_filter: TextEdit,
    pub clone_filter: TextEdit,
    pub modal_field_1: TextEdit,
    pub modal_field_2: TextEdit,
    pub modal_field_3: TextEdit,
    pub modal_textarea: TextEdit,
    pub merge_preview: Option<MergeTreePreview>,

    // UI overlays, chrome & layout widths
    pub foldout: Foldout,
    pub branch_foldout_tab: BranchFoldoutTab,
    pub dialog: Dialog,
    pub banner: Banner,
    pub context_menu: Option<ContextMenuState>,
    pub drag: DragState,
    pub progress: Option<GitProgress>,
    pub toasts: Vec<ToastNotice>,
    pub next_toast_id: u64,
    pub clock_secs: f64,
    pub last_auto_fetch_secs: f64,
    pub sidebar_width: f32,
    pub commit_files_width: f32,
    pub dragging_sidebar_resize: bool,
    pub dragging_commit_files_resize: bool,
    pub repo_gitignore_cache: String,
    pub repo_user_name_cache: String,
    pub repo_user_email_cache: String,

    // Background worker channels
    pub bg_tx: Option<Sender<BgCommand>>,
    pub bg_rx: Option<Receiver<BgEvent>>,
    pub fixture_mode: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new_empty()
    }
}

impl AppState {
    pub fn new_empty() -> Self {
        // Zero disk/process I/O in init() so first frame paints in <15ms; real store,
        // editors, shells, and initial repo load asynchronously via BgCommand::BootstrapApp.
        let store = PersistedStore::default();
        let editors = Vec::new();
        let shells = Vec::new();
        let sidebar_width = (store.prefs.sidebar_width as f32).clamp(200.0, 520.0);
        let commit_files_width = (store.prefs.commit_files_width as f32).clamp(180.0, 460.0);
        Self {
            store,
            editors,
            shells,
            system_dark: true,
            active_worktree_path: None,
            status: WorkingTreeStatus::default(),
            branches: Vec::new(),
            worktrees: Vec::new(),
            commits: Vec::new(),
            tags: Vec::new(),
            pull_requests: Vec::new(),
            remote_repos: Vec::new(),
            autocomplete_items: Vec::new(),
            active_tab: SidebarTab::Changes,
            tab_direction: 0,
            selected_change_paths: BTreeSet::new(),
            active_change_path: None,
            viewing_stash: false,
            active_stash_file: None,
            active_diff: None,
            diff_context_lines: 3,
            diff_revision: 1,
            force_large_paths: BTreeSet::new(),
            diff_options_open: false,
            undo_in_flight: false,
            stash_in_flight: false,
            history_search_active: None,
            repo_generation: 1,
            image_diff_mode: ImageDiffMode::TwoUp,
            image_swipe_fraction: 0.5,
            image_onion_opacity: 0.5,
            selected_commit_shas: Vec::new(),
            commit_details: None,
            active_commit_file: None,
            commit_file_diff: None,
            compare_mode: false,
            compare_tab: CompareTab::Behind,
            compare_data: None,
            commit_summary_expanded: false,
            commit_summary: TextEdit::new(""),
            commit_description: TextEdit::new(""),
            amend_mode: false,
            show_co_authors: false,
            co_authors_input: TextEdit::new(""),
            co_authors: Vec::new(),
            undo_commit: None,
            show_changes_filter: false,
            changes_filter: TextEdit::new(""),
            history_filter: TextEdit::new(""),
            repo_filter: TextEdit::new(""),
            branch_filter: TextEdit::new(""),
            worktree_filter: TextEdit::new(""),
            clone_filter: TextEdit::new(""),
            modal_field_1: TextEdit::new(""),
            modal_field_2: TextEdit::new(""),
            modal_field_3: TextEdit::new(""),
            modal_textarea: TextEdit::new(""),
            merge_preview: None,
            foldout: Foldout::None,
            branch_foldout_tab: BranchFoldoutTab::Branches,
            dialog: Dialog::None,
            banner: Banner::None,
            context_menu: None,
            drag: DragState::None,
            progress: None,
            toasts: Vec::new(),
            next_toast_id: 1,
            clock_secs: 0.0,
            last_auto_fetch_secs: 0.0,
            sidebar_width,
            commit_files_width,
            dragging_sidebar_resize: false,
            dragging_commit_files_resize: false,
            repo_gitignore_cache: String::new(),
            repo_user_name_cache: String::new(),
            repo_user_email_cache: String::new(),
            bg_tx: None,
            bg_rx: None,
            fixture_mode: false,
        }
    }

    pub fn is_dark(&self) -> bool {
        match self.store.prefs.theme {
            ThemePreference::Dark => true,
            ThemePreference::Light => false,
            ThemePreference::System => self.system_dark,
        }
    }

    pub fn theme(&self) -> GitTheme {
        GitTheme::for_mode(self.is_dark())
    }

    pub fn selected_repo(&self) -> Option<&Repository> {
        let id = self.store.selected_repo_id.as_ref()?;
        self.store.repositories.iter().find(|r| &r.id == id)
    }

    pub fn active_repo_path(&self) -> Option<PathBuf> {
        if let Some(wt) = &self.active_worktree_path {
            return Some(wt.clone());
        }
        self.selected_repo().map(|r| r.path.clone())
    }

    pub fn current_branch_name(&self) -> &str {
        self.status
            .current_branch
            .as_deref()
            .unwrap_or(if self.status.is_detached { "detached HEAD" } else { "main" })
    }

    pub fn active_pr(&self) -> Option<&PullRequest> {
        let branch = self.status.current_branch.as_deref()?;
        self.pull_requests.iter().find(|pr| pr.head_ref == branch)
    }

    pub fn active_account(&self) -> Option<&GitAccount> {
        self.store.accounts.first()
    }

    pub fn selected_editor(&self) -> Option<&ExternalEditor> {
        self.editors
            .iter()
            .find(|e| e.id == self.store.prefs.selected_editor_id)
            .or_else(|| self.editors.first())
    }

    pub fn selected_shell(&self) -> Option<&ExternalShell> {
        self.shells
            .iter()
            .find(|s| s.id == self.store.prefs.selected_shell_id)
            .or_else(|| self.shells.first())
    }

    pub fn send_bg(&self, cmd: BgCommand) {
        if let Some(tx) = &self.bg_tx
            && let Err(err) = tx.send(cmd) {
                tracing::warn!(%err, "worker channel closed");
            }
    }

    pub fn push_toast(&mut self, message: impl Into<String>, is_error: bool) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(ToastNotice {
            id,
            message: message.into(),
            is_error,
            expires_at: self.clock_secs + 4.0,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn save_prefs(&self) {
        if !self.fixture_mode
            && let Err(err) = persist::save_store(&self.store) {
                tracing::warn!(%err, "failed to save store");
            }
    }

    pub fn set_tab(&mut self, tab: SidebarTab) {
        if self.active_tab != tab {
            self.tab_direction = if tab == SidebarTab::History { 1 } else { -1 };
            self.active_tab = tab;
        }
    }

    pub fn toggle_foldout(&mut self, target: Foldout) {
        self.context_menu = None;
        self.diff_options_open = false;
        if self.foldout == target {
            self.foldout = Foldout::None;
        } else {
            self.foldout = target;
            match target {
                Foldout::Repositories => self.repo_filter.clear(),
                Foldout::Branches => self.branch_filter.clear(),
                Foldout::Worktrees => self.worktree_filter.clear(),
                Foldout::None => {}
            }
        }
    }

    pub fn close_overlays(&mut self) -> bool {
        if self.context_menu.is_some() {
            self.context_menu = None;
            return true;
        }
        if self.diff_options_open {
            self.diff_options_open = false;
            return true;
        }
        if self.dialog != Dialog::None {
            self.dialog = Dialog::None;
            self.merge_preview = None;
            return true;
        }
        if self.foldout != Foldout::None {
            self.foldout = Foldout::None;
            return true;
        }
        false
    }

    pub fn select_repository(&mut self, repo_id: RepoId) {
        self.store.selected_repo_id = Some(repo_id);
        self.active_worktree_path = None;
        self.reset_repo_scoped_state();
        self.save_prefs();
        self.request_refresh();
        self.request_github_metadata();
    }

    pub fn switch_worktree(&mut self, path: PathBuf) {
        self.active_worktree_path = Some(path);
        self.reset_repo_scoped_state();
        self.request_refresh();
    }

    pub fn reset_repo_scoped_state(&mut self) {
        self.repo_generation = self.repo_generation.wrapping_add(1);
        self.foldout = Foldout::None;
        self.status = WorkingTreeStatus::default();
        self.branches.clear();
        self.worktrees.clear();
        self.commits.clear();
        self.tags.clear();
        self.selected_change_paths.clear();
        self.active_change_path = None;
        self.active_diff = None;
        self.diff_context_lines = 3;
        self.diff_revision = self.diff_revision.wrapping_add(1);
        self.force_large_paths.clear();
        self.selected_commit_shas.clear();
        self.commit_details = None;
        self.active_commit_file = None;
        self.commit_file_diff = None;
        self.viewing_stash = false;
        self.active_stash_file = None;
        self.undo_commit = None;
        self.undo_in_flight = false;
        self.stash_in_flight = false;
        self.amend_mode = false;
        self.pull_requests.clear();
        self.autocomplete_items.clear();
        self.compare_mode = false;
        self.compare_data = None;
        self.merge_preview = None;
        self.history_search_active = None;
        self.banner = Banner::None;
    }

    /// Trigger a fast local-only git refresh + fs watcher update (never hits GitHub network).
    pub fn request_refresh(&self) {
        if self.fixture_mode {
            return;
        }
        if let Some(repo_path) = self.active_repo_path() {
            let default_branch = self
                .selected_repo()
                .map(|r| r.default_branch.clone())
                .unwrap_or_else(|| "main".to_string());
            self.send_bg(BgCommand::RefreshRepo {
                repo_path: repo_path.clone(),
                default_branch,
            });
            self.send_bg(BgCommand::WatchRepo { repo_path });
        }
    }

    /// Fetch GitHub PRs and issue/collaborator autocomplete on explicit triggers (repo open / PR tab).
    pub fn request_github_metadata(&self) {
        if self.fixture_mode {
            return;
        }
        if let (Some(acc), Some(repo)) = (self.active_account(), self.selected_repo())
            && let Some((owner, name)) = repo.github_owner_repo()
        {
            self.send_bg(BgCommand::FetchPullRequests {
                account: acc.clone(),
                owner: owner.to_string(),
                repo: name.to_string(),
            });
            self.send_bg(BgCommand::FetchAutocomplete {
                account: acc.clone(),
                owner: owner.to_string(),
                repo: name.to_string(),
            });
        }
    }

    /// Find an authenticated account whose endpoint matches `enterprise_host` (or GitHub.com).
    pub fn account_for_host(&self, enterprise_host: Option<&str>) -> Option<&GitAccount> {
        if let Some(h) = enterprise_host {
            let h_low = h.to_ascii_lowercase();
            self.store
                .accounts
                .iter()
                .find(|a| a.is_enterprise && a.endpoint.to_ascii_lowercase().contains(&h_low))
        } else {
            self.store
                .accounts
                .iter()
                .find(|a| !a.is_enterprise)
                .or_else(|| self.store.accounts.first())
        }
    }

    pub fn clear_modal_fields(&mut self) {
        self.modal_field_1.clear();
        self.modal_field_2.clear();
        self.modal_field_3.clear();
        self.modal_textarea.clear();
    }

    pub fn select_change_file(&mut self, path: String) {
        self.viewing_stash = false;
        self.active_change_path = Some(path.clone());
        self.selected_change_paths.clear();
        self.selected_change_paths.insert(path.clone());
        self.diff_context_lines = 3;
        if self.fixture_mode {
            return;
        }
        if let (Some(repo_path), Some(file)) = (
            self.active_repo_path(),
            self.status.files.iter().find(|f| f.path == path).cloned(),
        ) {
            self.send_bg(BgCommand::LoadWorkingDiff {
                repo_path,
                file,
                hide_whitespace: self.store.prefs.hide_whitespace_changes,
                context_lines: self.diff_context_lines,
                force_large: false,
            });
        }
    }

    pub fn select_commit(&mut self, sha: String, additive: bool, range_extend: bool) {
        if range_extend && !self.selected_commit_shas.is_empty() {
            if let (Some(first), Some(target)) = (
                self.commits.iter().position(|c| c.sha == self.selected_commit_shas[0]),
                self.commits.iter().position(|c| c.sha == sha),
            ) {
                let (lo, hi) = if first <= target { (first, target) } else { (target, first) };
                self.selected_commit_shas = self.commits[lo..=hi].iter().map(|c| c.sha.clone()).collect();
            }
        } else if additive {
            if let Some(pos) = self.selected_commit_shas.iter().position(|s| s == &sha) {
                if self.selected_commit_shas.len() > 1 {
                    self.selected_commit_shas.remove(pos);
                }
            } else {
                self.selected_commit_shas.push(sha);
            }
        } else {
            self.selected_commit_shas = vec![sha];
        }
        if self.fixture_mode {
            return;
        }
        if let Some(repo_path) = self.active_repo_path() {
            let selected: Vec<Commit> = self
                .commits
                .iter()
                .filter(|c| self.selected_commit_shas.contains(&c.sha))
                .cloned()
                .collect();
            if !selected.is_empty() {
                self.send_bg(BgCommand::LoadCommitDetails { repo_path, commits: selected });
            }
        }
    }

    pub fn selected_file_count(&self) -> usize {
        self.status.files.iter().filter(|f| !f.selection.is_none()).count()
    }

    pub fn can_commit(&self) -> bool {
        let has_files = self.selected_file_count() > 0 || self.amend_mode;
        let has_summary = !self.commit_summary.text.trim().is_empty();
        has_files && has_summary
    }

    pub fn trigger_commit(&mut self) {
        if !self.can_commit() {
            return;
        }
        let Some(repo_path) = self.active_repo_path() else { return };
        let req = CommitRequest {
            summary: self.commit_summary.text.clone(),
            description: self.commit_description.text.clone(),
            co_authors: self.co_authors.clone(),
            amend: self.amend_mode,
            files: self.status.files.clone(),
        };
        if self.fixture_mode {
            self.undo_commit = Some(UndoCommitInfo {
                sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678".into(),
                short_sha: "a1b2c3d".into(),
                summary: req.summary.clone(),
                body: req.description.clone(),
                co_authors: req.co_authors.clone(),
                timestamp: 1796140800,
            });
            self.commit_summary.clear();
            self.commit_description.clear();
            self.amend_mode = false;
            self.push_toast("Committed changes", false);
            return;
        }
        self.send_bg(BgCommand::CreateCommit { repo_path, req });
    }

    pub fn execute_context_action(&mut self, action: ContextMenuAction) {
        self.context_menu = None;
        let repo_path = self.active_repo_path();
        match action {
            ContextMenuAction::DiscardFile(path) => {
                self.dialog = Dialog::DiscardChanges { paths: vec![path], discard_all: false };
            }
            ContextMenuAction::DiscardAllChanges => {
                self.dialog = Dialog::DiscardChanges { paths: Vec::new(), discard_all: true };
            }
            ContextMenuAction::StashAllChanges => {
                if let Some(p) = repo_path {
                    let b = self.current_branch_name().to_string();
                    self.send_bg(BgCommand::StashAll { repo_path: p, branch_name: b });
                }
            }
            ContextMenuAction::IgnoreFile(path) => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::IgnorePattern { repo_path: p, pattern: path });
                }
            }
            ContextMenuAction::IgnoreExtension(ext) => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::IgnorePattern { repo_path: p, pattern: format!("*.{ext}") });
                }
            }
            ContextMenuAction::OpenFileInEditor(path) => {
                if let (Some(p), Some(ed)) = (repo_path, self.selected_editor().cloned())
                    && let Err(err) = persist::open_in_editor(&ed, &p.join(path)) {
                        self.push_toast(format!("Open failed: {err}"), true);
                    }
            }
            ContextMenuAction::RevealFile(path) => {
                if let Some(p) = repo_path
                    && let Err(err) = persist::reveal_in_file_manager(&p.join(path)) {
                        self.push_toast(format!("Reveal failed: {err}"), true);
                    }
            }
            ContextMenuAction::CopyFilePath(path) => {
                if let Some(p) = repo_path {
                    let full = p.join(path).to_string_lossy().to_string();
                    copy_to_clipboard(&full);
                    self.push_toast("Copied full path", false);
                }
            }
            ContextMenuAction::CopyRelativePath(path) => {
                copy_to_clipboard(&path);
                self.push_toast("Copied relative path", false);
            }
            ContextMenuAction::IncludeAllFiles => {
                for f in &mut self.status.files {
                    f.selection = LineSelection::All;
                }
            }
            ContextMenuAction::ExcludeAllFiles => {
                for f in &mut self.status.files {
                    f.selection = LineSelection::None;
                }
            }
            ContextMenuAction::AmendCommit => {
                if let Some(first) = self.commits.first().cloned() {
                    self.set_tab(SidebarTab::Changes);
                    self.amend_mode = true;
                    self.commit_summary.replace_text(first.summary);
                    self.commit_description.replace_text(first.body);
                }
            }
            ContextMenuAction::UndoCommit => {
                if self.undo_in_flight || self.progress.is_some() {
                    return;
                }
                if let Some(p) = repo_path {
                    self.undo_in_flight = true;
                    if let Some(info) = self.undo_commit.take()
                        && self.commit_summary.text.trim().is_empty()
                    {
                        self.commit_summary.replace_text(info.summary);
                        self.commit_description.replace_text(info.body);
                        self.co_authors = info.co_authors;
                    }
                    self.send_bg(BgCommand::UndoLastCommit { repo_path: p });
                }
            }
            ContextMenuAction::RevertCommit(sha) => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::RevertCommit { repo_path: p, sha });
                }
            }
            ContextMenuAction::ResetCommit(sha, mode) => {
                if let Some(c) = self.commits.iter().find(|c| c.sha == sha).cloned() {
                    self.dialog = Dialog::ResetConfirm {
                        sha: c.sha,
                        short_sha: c.short_sha,
                        summary: c.summary,
                        mode,
                    };
                }
            }
            ContextMenuAction::CheckoutCommit(sha) => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::CheckoutCommit { repo_path: p, sha });
                }
            }
            ContextMenuAction::CherryPickCommits(shas) => {
                self.dialog = Dialog::CherryPick { shas, target_branch: None };
            }
            ContextMenuAction::SquashSelectedCommits => {
                if self.selected_commit_shas.len() >= 2 {
                    let target = self.selected_commit_shas.last().cloned().unwrap_or_default();
                    let sources = self.selected_commit_shas[..self.selected_commit_shas.len() - 1].to_vec();
                    let combined = self
                        .commits
                        .iter()
                        .find(|c| c.sha == target)
                        .map(|c| c.summary.clone())
                        .unwrap_or_default();
                    self.modal_field_1.replace_text(combined);
                    self.modal_textarea.clear();
                    self.dialog = Dialog::SquashCommits { target_sha: target, source_shas: sources };
                }
            }
            ContextMenuAction::CreateBranchFromCommit(sha) => {
                self.modal_field_1.clear();
                self.dialog = Dialog::CreateBranch { from_commit: Some(sha), use_default_branch: false };
            }
            ContextMenuAction::CreateTagOnCommit(sha) => {
                self.modal_field_1.clear();
                self.modal_field_2.clear();
                self.dialog = Dialog::CreateTag { target_sha: sha };
            }
            ContextMenuAction::CopyCommitSha(sha) => {
                copy_to_clipboard(&sha);
                self.push_toast("Copied commit SHA", false);
            }
            ContextMenuAction::ViewCommitOnGitHub(sha) => {
                if let Some(repo) = self.selected_repo()
                    && let Some((o, n)) = repo.github_owner_repo() {
                        let ent = match &repo.host {
                            RepoHost::GitHub { enterprise_host, .. } => enterprise_host.as_deref(),
                            RepoHost::Other => None,
                        };
                        let url = github::web_commit_url(o, n, &sha, ent);
                        open_external_url(&url);
                    }
            }
            ContextMenuAction::SwitchBranch(name, is_remote) => {
                if !self.status.files.is_empty() {
                    self.dialog = Dialog::SwitchBranchDirty {
                        target_branch: name,
                        is_remote,
                        leave_on_current: true,
                    };
                } else if let Some(p) = repo_path {
                    self.foldout = Foldout::None;
                    self.send_bg(BgCommand::SwitchBranch {
                        repo_path: p,
                        name,
                        is_remote,
                        stash_first: false,
                    });
                }
            }
            ContextMenuAction::RenameBranch(old_name) => {
                self.modal_field_1.replace_text(old_name.clone());
                self.dialog = Dialog::RenameBranch { old_name };
            }
            ContextMenuAction::DeleteBranch(branch_name) => {
                self.dialog = Dialog::DeleteBranch { branch_name, delete_remote: false };
            }
            ContextMenuAction::MergeBranchIntoCurrent(branch) => {
                self.merge_preview = None;
                self.dialog = Dialog::MergeOrRebase {
                    mode: MergeDialogMode::Merge,
                    selected_branch: Some(branch.clone()),
                };
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::PreviewMerge { repo_path: p, source_branch: branch });
                }
            }
            ContextMenuAction::RebaseCurrentOnto(branch) => {
                self.merge_preview = None;
                self.dialog = Dialog::MergeOrRebase {
                    mode: MergeDialogMode::Rebase,
                    selected_branch: Some(branch.clone()),
                };
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::PreviewMerge { repo_path: p, source_branch: branch });
                }
            }
            ContextMenuAction::CreateWorktreeForBranch(branch) => {
                self.clear_modal_fields();
                self.modal_field_1.replace_text(branch.replace('/', "-"));
                self.modal_field_2.replace_text(branch);
                self.dialog = Dialog::CreateWorktree {
                    repo_id: self.store.selected_repo_id.clone(),
                    create_new_branch: false,
                };
            }
            ContextMenuAction::OpenRepoInEditor(id) => {
                if let (Some(r), Some(ed)) = (
                    self.store.repositories.iter().find(|r| r.id == id),
                    self.selected_editor().cloned(),
                )
                    && let Err(err) = persist::open_in_editor(&ed, &r.path) {
                        self.push_toast(format!("Open failed: {err}"), true);
                    }
            }
            ContextMenuAction::OpenRepoInShell(id) => {
                if let (Some(r), Some(sh)) = (
                    self.store.repositories.iter().find(|r| r.id == id),
                    self.selected_shell().cloned(),
                )
                    && let Err(err) = persist::open_in_shell(&sh, &r.path) {
                        self.push_toast(format!("Open terminal failed: {err}"), true);
                    }
            }
            ContextMenuAction::RevealRepo(id) => {
                if let Some(r) = self.store.repositories.iter().find(|r| r.id == id)
                    && let Err(err) = persist::reveal_in_file_manager(&r.path) {
                        self.push_toast(format!("Reveal failed: {err}"), true);
                    }
            }
            ContextMenuAction::RenameRepoAlias(id) => {
                let current = self
                    .store
                    .repositories
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.display_name().to_string())
                    .unwrap_or_default();
                self.modal_field_1.replace_text(current);
                self.dialog = Dialog::RepoAlias { repo_id: id };
            }
            ContextMenuAction::OpenRepositorySettings(id) => {
                if self.store.selected_repo_id.as_ref() != Some(&id) {
                    self.select_repository(id);
                }
                self.clear_modal_fields();
                self.foldout = Foldout::None;
                self.dialog = Dialog::RepositorySettings { tab: RepoSettingsTab::Remote };
            }
            ContextMenuAction::NewWorktreeForRepo(id) => {
                self.clear_modal_fields();
                self.dialog = Dialog::CreateWorktree {
                    repo_id: Some(id),
                    create_new_branch: true,
                };
            }
            ContextMenuAction::RemoveRepo(id) => {
                let target = self.store.repositories.iter().find(|r| r.id == id).cloned();
                if let Some(repo) = target {
                    if self.store.prefs.confirm_repo_removal && !repo.missing {
                        self.dialog = Dialog::ConfirmRemoveRepo {
                            repo_id: repo.id.clone(),
                            name: repo.display_name().to_string(),
                        };
                        return;
                    }
                    self.store.repositories.retain(|r| r.id != id);
                    if self.store.selected_repo_id.as_ref() == Some(&id) {
                        self.store.selected_repo_id = self.store.repositories.first().map(|r| r.id.clone());
                        self.reset_repo_scoped_state();
                    }
                    self.save_prefs();
                    self.request_refresh();
                }
            }
            ContextMenuAction::DiscardSelectedLines => {
                if let (Some(p), Some(path)) = (repo_path, self.active_change_path.clone())
                    && let Some(file) = self.status.files.iter().find(|f| f.path == path).cloned()
                {
                    let selection = file.selection.clone();
                    self.send_bg(BgCommand::DiscardSelectedLines {
                        repo_path: p,
                        file,
                        selection,
                    });
                }
            }
            ContextMenuAction::CheckoutPullRequest {
                number,
                head_ref,
                head_sha,
                head_repo_clone_url,
            } => {
                if let Some(p) = repo_path {
                    self.foldout = Foldout::None;
                    self.send_bg(BgCommand::CheckoutPullRequest {
                        repo_path: p,
                        number,
                        head_ref,
                        head_sha,
                        head_repo_clone_url,
                    });
                }
            }
            ContextMenuAction::OpenWorktreeInEditor(path) => {
                if let Some(ed) = self.selected_editor().cloned()
                    && let Err(err) = persist::open_in_editor(&ed, &path) {
                        self.push_toast(format!("Open failed: {err}"), true);
                    }
            }
            ContextMenuAction::OpenWorktreeInShell(path) => {
                if let Some(sh) = self.selected_shell().cloned()
                    && let Err(err) = persist::open_in_shell(&sh, &path) {
                        self.push_toast(format!("Open terminal failed: {err}"), true);
                    }
            }
            ContextMenuAction::RevealWorktree(path) => {
                if let Err(err) = persist::reveal_in_file_manager(&path) {
                    self.push_toast(format!("Reveal failed: {err}"), true);
                }
            }
            ContextMenuAction::RenameWorktree(old_path, old_name) => {
                self.modal_field_1.replace_text(old_name.clone());
                self.dialog = Dialog::RenameWorktree { old_path, old_name };
            }
            ContextMenuAction::ToggleLockWorktree(path, lock) => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::ToggleLockWorktree { repo_path: p, path, lock });
                }
            }
            ContextMenuAction::DeleteWorktree(path, name) => {
                self.dialog = Dialog::DeleteWorktree { path, name, force: false };
            }
            ContextMenuAction::FetchOrigin => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::Fetch { repo_path: p });
                }
            }
            ContextMenuAction::PullOrigin => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::Pull { repo_path: p, rebase: false });
                }
            }
            ContextMenuAction::PullRebaseOrigin => {
                if let Some(p) = repo_path {
                    self.send_bg(BgCommand::Pull { repo_path: p, rebase: true });
                }
            }
            ContextMenuAction::ForcePushOrigin => {
                let b = self.current_branch_name().to_string();
                self.dialog = Dialog::ForcePushConfirm { branch: b };
            }
            ContextMenuAction::ViewRepoOnGitHub => {
                if let Some(repo) = self.selected_repo()
                    && let Some((o, n)) = repo.github_owner_repo() {
                        let ent = match &repo.host {
                            RepoHost::GitHub { enterprise_host, .. } => enterprise_host.as_deref(),
                            RepoHost::Other => None,
                        };
                        open_external_url(&github::web_repo_url(o, n, ent));
                    }
            }
            ContextMenuAction::CreateIssueOnGitHub => {
                if let Some(repo) = self.selected_repo()
                    && let Some((o, n)) = repo.github_owner_repo() {
                        let ent = match &repo.host {
                            RepoHost::GitHub { enterprise_host, .. } => enterprise_host.as_deref(),
                            RepoHost::Other => None,
                        };
                        open_external_url(&github::web_new_issue_url(o, n, ent));
                    }
            }
            ContextMenuAction::OpenCloneDialog => {
                self.foldout = Foldout::None;
                self.modal_field_1.clear();
                self.modal_field_2.replace_text(self.store.prefs.clone_base_dir.to_string_lossy().to_string());
                self.dialog = Dialog::CloneRepository { tab: CloneTab::GitHubCom, selected_url: None };
                if let Some(acc) = self.active_account().cloned() {
                    self.send_bg(BgCommand::FetchRemoteRepos { account: acc });
                }
            }
            ContextMenuAction::OpenCreateRepoDialog => {
                self.foldout = Foldout::None;
                self.modal_field_1.clear();
                self.modal_field_2.clear();
                self.modal_field_3.replace_text(self.store.prefs.clone_base_dir.to_string_lossy().to_string());
                self.dialog = Dialog::CreateRepository { init_readme: true, gitignore_idx: 0, license_idx: 0 };
            }
            ContextMenuAction::OpenAddLocalDialog => {
                self.foldout = Foldout::None;
                self.modal_field_1.clear();
                self.dialog = Dialog::AddLocalRepository;
            }
        }
    }

    /// Populate rich realistic demo state for headless snapshots and automated visual checks.
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(clippy::single_range_in_vec_init)]
    pub fn load_demo_fixture(&mut self, dark: bool) {
        self.fixture_mode = true;
        self.store.prefs.theme = if dark { ThemePreference::Dark } else { ThemePreference::Light };
        self.store.prefs.git_user_name = "Alex Chen".into();
        self.store.prefs.git_user_email = "alex@example.com".into();
        self.repo_user_name_cache = "Alex Chen".into();
        self.repo_user_email_cache = "alex@example.com".into();
        self.store.accounts = vec![GitAccount {
            id: "1".into(),
            login: "alexchen".into(),
            name: "Alex Chen".into(),
            email: "alex@example.com".into(),
            endpoint: "https://api.github.com".into(),
            avatar_url: None,
            token: String::new(),
            is_enterprise: false,
        }];
        let repo_id = RepoId("R44VC0RP/graft".into());
        self.store.repositories = vec![
            Repository {
                id: repo_id.clone(),
                path: PathBuf::from("/workspace/graft"),
                name: "graft".into(),
                alias: None,
                host: RepoHost::GitHub {
                    owner: "R44VC0RP".into(),
                    name: "graft".into(),
                    enterprise_host: None,
                },
                remote_url: Some("https://github.com/R44VC0RP/graft.git".into()),
                is_private: false,
                is_fork: false,
                parent_full_name: None,
                fork_behavior: ForkBehavior::ContributeToParent,
                default_branch: "main".into(),
                missing: false,
                last_opened_epoch: 1796140800,
                last_fetched_epoch: Some(1796140500),
                cached_dirty: true,
                cached_branch: "feat/virtual-diff-gutter".into(),
                cached_ahead: 2,
                cached_behind: 0,
            },
            Repository {
                id: RepoId("anomalyco/rune".into()),
                path: PathBuf::from("/workspace/rune"),
                name: "rune".into(),
                alias: None,
                host: RepoHost::GitHub {
                    owner: "R44VC0RP".into(),
                    name: "rune".into(),
                    enterprise_host: None,
                },
                remote_url: Some("https://github.com/anomalyco/rune.git".into()),
                is_private: false,
                is_fork: false,
                parent_full_name: None,
                fork_behavior: ForkBehavior::ContributeToParent,
                default_branch: "dev".into(),
                missing: false,
                last_opened_epoch: 1796130000,
                last_fetched_epoch: Some(1796130000),
                cached_dirty: false,
                cached_branch: "dev".into(),
                cached_ahead: 0,
                cached_behind: 3,
            },
            Repository {
                id: RepoId("local/sandbox".into()),
                path: PathBuf::from("/workspace/sandbox"),
                name: "sandbox".into(),
                alias: None,
                host: RepoHost::Other,
                remote_url: None,
                is_private: true,
                is_fork: false,
                parent_full_name: None,
                fork_behavior: ForkBehavior::ForMyOwnPurposes,
                default_branch: "main".into(),
                missing: false,
                last_opened_epoch: 1796100000,
                last_fetched_epoch: None,
                cached_dirty: true,
                cached_branch: "main".into(),
                cached_ahead: 0,
                cached_behind: 0,
            },
        ];
        self.store.selected_repo_id = Some(repo_id);

        let mut partial = BTreeSet::new();
        partial.insert(2);
        partial.insert(3);
        partial.insert(4);

        self.status = WorkingTreeStatus {
            current_branch: Some("feat/virtual-diff-gutter".into()),
            head_sha: Some("8f3a12c94b0e12d4567890abcdef1234567890ab".into()),
            is_detached: false,
            is_unborn: false,
            upstream: Some("origin/feat/virtual-diff-gutter".into()),
            ahead_behind: AheadBehind { ahead: 2, behind: 0 },
            repo_path: PathBuf::from("/workspace/graft"),
            operation: RepoOperationState::None,
            has_stash_for_branch: true,
            stashes: vec![StashEntry {
                index: 0,
                ref_name: "stash@{0}".into(),
                branch_name: "feat/virtual-diff-gutter".into(),
                message: "WIP on feat/virtual-diff-gutter: experimental gutter drag".into(),
                timestamp: 1796138000,
                files: vec![FileChange {
                    path: "apps/desktop/src/theme.rs".into(),
                    old_path: None,
                    status: FileStatusKind::Modified,
                    staged_status: None,
                    unstaged_status: Some('M'),
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 14,
                    deletions: 3,
                    selection: LineSelection::All,
                }],
            }],
            files: vec![
                FileChange {
                    path: "apps/desktop/src/diff_view.rs".into(),
                    old_path: None,
                    status: FileStatusKind::Modified,
                    staged_status: None,
                    unstaged_status: Some('M'),
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 24,
                    deletions: 7,
                    selection: LineSelection::Partial(partial),
                },
                FileChange {
                    path: "crates/git-core/src/diff.rs".into(),
                    old_path: None,
                    status: FileStatusKind::Modified,
                    staged_status: Some('M'),
                    unstaged_status: None,
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 48,
                    deletions: 12,
                    selection: LineSelection::All,
                },
                FileChange {
                    path: "crates/git-core/src/worktree.rs".into(),
                    old_path: None,
                    status: FileStatusKind::Untracked,
                    staged_status: None,
                    unstaged_status: Some('?'),
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 112,
                    deletions: 0,
                    selection: LineSelection::All,
                },
                FileChange {
                    path: "apps/desktop/src/old_toolbar.rs".into(),
                    old_path: None,
                    status: FileStatusKind::Deleted,
                    staged_status: None,
                    unstaged_status: Some('D'),
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 0,
                    deletions: 85,
                    selection: LineSelection::All,
                },
                FileChange {
                    path: "apps/desktop/src/foldouts.rs".into(),
                    old_path: Some("apps/desktop/src/popovers.rs".into()),
                    status: FileStatusKind::Renamed,
                    staged_status: Some('R'),
                    unstaged_status: None,
                    is_submodule: false,
                    conflict_markers: 0,
                    additions: 9,
                    deletions: 4,
                    selection: LineSelection::None,
                },
            ],
        };

        self.worktrees = vec![
            WorktreeInfo {
                path: PathBuf::from("/workspace/graft"),
                name: "graft".into(),
                branch: Some("feat/virtual-diff-gutter".into()),
                head_sha: "8f3a12c".into(),
                is_main: true,
                is_bare: false,
                is_detached: false,
                is_locked: false,
                lock_reason: None,
                is_prunable: false,
                missing: false,
            },
            WorktreeInfo {
                path: PathBuf::from("/workspace/graft-hotfix"),
                name: "graft-hotfix".into(),
                branch: Some("fix/windows-crlf".into()),
                head_sha: "4c901de".into(),
                is_main: false,
                is_bare: false,
                is_detached: false,
                is_locked: true,
                lock_reason: Some("release verification".into()),
                is_prunable: false,
                missing: false,
            },
        ];

        self.branches = vec![
            Branch {
                name: "main".into(),
                short_name: "main".into(),
                kind: BranchKind::Local,
                upstream: Some("origin/main".into()),
                tip_sha: "1a2b3c4".into(),
                tip_timestamp: 1796120000,
                tip_author: "Alex Chen".into(),
                is_head: false,
                is_default: true,
                ahead_behind: Some(AheadBehind { ahead: 0, behind: 0 }),
            },
            Branch {
                name: "feat/virtual-diff-gutter".into(),
                short_name: "feat/virtual-diff-gutter".into(),
                kind: BranchKind::Local,
                upstream: Some("origin/feat/virtual-diff-gutter".into()),
                tip_sha: "8f3a12c".into(),
                tip_timestamp: 1796140400,
                tip_author: "Alex Chen".into(),
                is_head: true,
                is_default: false,
                ahead_behind: Some(AheadBehind { ahead: 2, behind: 0 }),
            },
            Branch {
                name: "fix/windows-crlf".into(),
                short_name: "fix/windows-crlf".into(),
                kind: BranchKind::Local,
                upstream: None,
                tip_sha: "4c901de".into(),
                tip_timestamp: 1796090000,
                tip_author: "Alex Chen".into(),
                is_head: false,
                is_default: false,
                ahead_behind: None,
            },
            Branch {
                name: "origin/feat/image-swipe".into(),
                short_name: "origin/feat/image-swipe".into(),
                kind: BranchKind::Remote,
                upstream: None,
                tip_sha: "9e771aa".into(),
                tip_timestamp: 1796050000,
                tip_author: "Sam Rivera".into(),
                is_head: false,
                is_default: false,
                ahead_behind: None,
            },
        ];

        self.pull_requests = vec![
            PullRequest {
                number: 42,
                title: "Add interactive line- and hunk-level partial staging in virtual diff".into(),
                body: "Implements click/drag gutter selection and partial patch staging.".into(),
                author_login: "alexchen".into(),
                head_ref: "feat/virtual-diff-gutter".into(),
                head_sha: "8f3a12c94b0e12d4567890abcdef1234567890ab".into(),
                head_repo_clone_url: None,
                base_ref: "main".into(),
                draft: false,
                html_url: "https://github.com/R44VC0RP/graft/pull/42".into(),
                updated_at: "10 minutes ago".into(),
                ci_status: Some(CheckStatus::Success),
                checks: vec![
                    CheckRun {
                        id: 1,
                        name: "cargo clippy & test (macos-arm64)".into(),
                        app_name: "GitHub Actions".into(),
                        status: CheckStatus::Success,
                        conclusion: Some("success".into()),
                        details_url: None,
                        duration_secs: Some(48),
                        workflow_run_id: Some(901),
                    },
                    CheckRun {
                        id: 2,
                        name: "headless visual diff gate".into(),
                        app_name: "GitHub Actions".into(),
                        status: CheckStatus::Success,
                        conclusion: Some("success".into()),
                        details_url: None,
                        duration_secs: Some(19),
                        workflow_run_id: Some(901),
                    },
                ],
            },
            PullRequest {
                number: 41,
                title: "Image diff swipe & onion-skin overlay shaders".into(),
                body: "Adds GPU-accelerated image comparison modes.".into(),
                author_login: "samrivera".into(),
                head_ref: "feat/image-swipe".into(),
                head_sha: "9e771aa000000000000000000000000000000001".into(),
                head_repo_clone_url: None,
                base_ref: "main".into(),
                draft: true,
                html_url: "https://github.com/R44VC0RP/graft/pull/41".into(),
                updated_at: "2 hours ago".into(),
                ci_status: Some(CheckStatus::Pending),
                checks: Vec::new(),
            },
        ];

        self.commits = vec![
            Commit {
                sha: "8f3a12c94b0e12d4567890abcdef1234567890ab".into(),
                short_sha: "8f3a12c".into(),
                parent_shas: vec!["7e21bb0011223344556677889900aabbccddeeff".into()],
                summary: "Add word-level intra-line diff highlights in virtual rows".into(),
                body: "Computes exact UTF-8 byte ranges with similar::TextDiff::from_words
so modified tokens highlight smoothly inside syntax-colored lines.".into(),
                author_name: "Alex Chen".into(),
                author_email: "alex@example.com".into(),
                author_timestamp: 1796140400,
                committer_name: "Alex Chen".into(),
                committer_email: "alex@example.com".into(),
                committer_timestamp: 1796140400,
                co_authors: vec![CoAuthor {
                    name: "Sam Rivera".into(),
                    email: "sam@example.com".into(),
                    username: Some("samrivera".into()),
                }],
                tags: vec!["v0.2.0-beta".into()],
                is_unpushed: true,
            },
            Commit {
                sha: "7e21bb0011223344556677889900aabbccddeeff".into(),
                short_sha: "7e21bb0".into(),
                parent_shas: vec!["1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".into()],
                summary: "Wire git worktree list, create, rename and lock in toolbar".into(),
                body: String::new(),
                author_name: "Alex Chen".into(),
                author_email: "alex@example.com".into(),
                author_timestamp: 1796135000,
                committer_name: "Alex Chen".into(),
                committer_email: "alex@example.com".into(),
                committer_timestamp: 1796135000,
                co_authors: Vec::new(),
                tags: Vec::new(),
                is_unpushed: true,
            },
            Commit {
                sha: "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".into(),
                short_sha: "1a2b3c4".into(),
                parent_shas: Vec::new(),
                summary: "Initial Rune shell mirroring GitHub Desktop 3.6.3 layout".into(),
                body: "Sets up 50px toolbar, 29px Changes/History tabs, and Primer dark/light themes.".into(),
                author_name: "Alex Chen".into(),
                author_email: "alex@example.com".into(),
                author_timestamp: 1796120000,
                committer_name: "Alex Chen".into(),
                committer_email: "alex@example.com".into(),
                committer_timestamp: 1796120000,
                co_authors: Vec::new(),
                tags: vec!["v0.1.0".into()],
                is_unpushed: false,
            },
        ];

        self.active_change_path = Some("apps/desktop/src/diff_view.rs".into());
        self.selected_change_paths.insert("apps/desktop/src/diff_view.rs".into());
        self.selected_commit_shas = vec![self.commits[0].sha.clone()];
        self.commit_details = Some(CommitDetails {
            commits: vec![self.commits[0].clone()],
            files: self.status.files[0..2].to_vec(),
            total_additions: 72,
            total_deletions: 19,
        });
        self.active_commit_file = Some("apps/desktop/src/diff_view.rs".into());

        let demo_diff = FileDiffData {
            path: "apps/desktop/src/diff_view.rs".into(),
            old_path: None,
            status: FileStatusKind::Modified,
            additions: 6,
            deletions: 3,
            raw_patch: String::new(),
            kind: FileDiffKind::Text {
                max_line_number: 64,
                is_eof_newline_changed: false,
                total_lines: 13,
                hunks: vec![DiffHunk {
                    header: "@@ -38,9 +38,12 @@ fn render_diff_row(".into(),
                    section_heading: "fn render_diff_row(".into(),
                    old_start: 38,
                    old_count: 9,
                    new_start: 38,
                    new_count: 12,
                    can_expand_up: true,
                    can_expand_down: true,
                    lines: vec![
                        DiffLine { kind: DiffLineKind::Context, old_line: Some(38), new_line: Some(38), text: "pub fn render_diff_row(t: &GitTheme, line: &DiffLine, selected: bool) -> El {".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 0 },
                        DiffLine { kind: DiffLineKind::Context, old_line: Some(39), new_line: Some(39), text: "    let bg = match line.kind {".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 1 },
                        DiffLine { kind: DiffLineKind::Removed, old_line: Some(40), new_line: None, text: "        DiffLineKind::Added => t.success_bg,".into(), no_newline: false, word_highlights: Vec::from([31..43]), flat_index: 2 },
                        DiffLine { kind: DiffLineKind::Removed, old_line: Some(41), new_line: None, text: "        DiffLineKind::Removed => t.danger_bg,".into(), no_newline: false, word_highlights: Vec::from([33..44]), flat_index: 3 },
                        DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(40), text: "        DiffLineKind::Added => t.diff_add_bg,".into(), no_newline: false, word_highlights: Vec::from([31..44]), flat_index: 4 },
                        DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(41), text: "        DiffLineKind::Removed => t.diff_del_bg,".into(), no_newline: false, word_highlights: Vec::from([33..46]), flat_index: 5 },
                        DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(42), text: "        DiffLineKind::HunkHeader => t.diff_hunk_bg,".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 6 },
                        DiffLine { kind: DiffLineKind::Context, old_line: Some(42), new_line: Some(43), text: "        DiffLineKind::Context => t.diff_bg,".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 7 },
                        DiffLine { kind: DiffLineKind::Context, old_line: Some(43), new_line: Some(44), text: "    };".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 8 },
                        DiffLine { kind: DiffLineKind::Removed, old_line: Some(44), new_line: None, text: "    row().h(20.0).fill(bg).child(text(&line.text))".into(), no_newline: false, word_highlights: Vec::from([33..50]), flat_index: 9 },
                        DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(45), text: "    let spans = highlight_diff_line(t, &line.text, &line.word_highlights);".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 10 },
                        DiffLine { kind: DiffLineKind::Added, old_line: None, new_line: Some(46), text: "    row().h(DIFF_LINE_HEIGHT).fill(bg).child(rich(&line.text, spans))".into(), no_newline: false, word_highlights: Vec::from([45..69]), flat_index: 11 },
                        DiffLine { kind: DiffLineKind::Context, old_line: Some(45), new_line: Some(47), text: "}".into(), no_newline: false, word_highlights: Vec::new(), flat_index: 12 },
                    ],
                }],
            },
        };
        self.active_diff = Some(demo_diff.clone());
        self.commit_file_diff = Some(demo_diff);
        self.undo_commit = Some(UndoCommitInfo {
            sha: self.commits[0].sha.clone(),
            short_sha: self.commits[0].short_sha.clone(),
            summary: self.commits[0].summary.clone(),
            body: self.commits[0].body.clone(),
            co_authors: self.commits[0].co_authors.clone(),
            timestamp: self.commits[0].author_timestamp,
        });
        self.commit_summary.replace_text("Wire interactive partial line staging in gutter");
    }
}
