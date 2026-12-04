//! Graft — A blazing-fast native Rune recreation of GitHub Desktop 3.6.3.
//!
//! The app is this library: `main.rs` runs it in a window, and `../../web/` builds it for the
//! browser (wasm32 + WebGPU, `web.rs`), where the Git engine's worker is answered by an in-memory
//! demo repository (`web_git.rs`, over the model in `demo.rs`).

mod changes;
mod demo;
mod dialogs;
mod diff_view;
mod foldouts;
mod history;
mod icons;
mod state;
mod theme;
mod toolbar;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
mod web_git;
mod worker;

use git_core::*;
#[cfg(not(target_arch = "wasm32"))]
use rune::{App, AppSpec, MenuItem, Shortcut, Waker};
use rune::{Cursor, Cx, Drag, El, Key, KeyEvent, Phase, Transition, Tx, col, el, row, text};

#[cfg(not(target_arch = "wasm32"))]
use crate::state::BgCommand;
use crate::state::{
    AppState, ContextMenuAction, Dialog, Foldout, MergeDialogMode, SettingsTab, SidebarTab,
};
use crate::theme::{
    FONT_SM_MEDIUM, FONT_SM_SEMIBOLD, FONT_UI_SEMIBOLD, HOVER_IN, HOVER_OUT, SIDEBAR_MAX_W,
    SIDEBAR_MIN_W, SPRING_TAB, TAB_BAR_HEIGHT,
};

/// The window's size when it opens, and the smallest it can be, in points. The browser build lays
/// the app out at `SIZE` too when it shows in place of its still (`web.rs`).
pub const SIZE: (f32, f32) = (1280.0, 820.0);
pub const MIN_SIZE: (f32, f32) = (900.0, 580.0);

#[cfg(not(target_arch = "wasm32"))]
type SceneEntry = (&'static str, fn(&mut AppState));

#[cfg(not(target_arch = "wasm32"))]
const SCENES: &[SceneEntry] = &[
    ("changes-dark", |s| s.load_demo_fixture(true)),
    ("changes-light", |s| s.load_demo_fixture(false)),
    ("split-diff", |s| {
        s.load_demo_fixture(true);
        s.store.prefs.diff_mode = DiffLayoutMode::Split;
    }),
    ("history-dark", |s| {
        s.load_demo_fixture(true);
        s.active_tab = SidebarTab::History;
    }),
    ("repo-foldout", |s| {
        s.load_demo_fixture(true);
        s.foldout = Foldout::Repositories;
    }),
    ("branch-foldout", |s| {
        s.load_demo_fixture(true);
        s.foldout = Foldout::Branches;
    }),
    ("worktree-foldout", |s| {
        s.load_demo_fixture(true);
        s.foldout = Foldout::Worktrees;
    }),
    ("no-changes", |s| {
        s.load_demo_fixture(true);
        s.status.files.clear();
        s.active_change_path = None;
        s.active_diff = None;
    }),
    ("conflicts", |s| {
        s.load_demo_fixture(true);
        s.status.operation = RepoOperationState::Merging {
            source_branch: Some("main".into()),
            conflicts: vec![
                ConflictFile {
                    path: "apps/desktop/src/diff_view.rs".into(),
                    conflict_markers: 3,
                    our_status: "modified".into(),
                    their_status: "modified".into(),
                },
                ConflictFile {
                    path: "crates/git-core/src/diff.rs".into(),
                    conflict_markers: 1,
                    our_status: "modified".into(),
                    their_status: "modified".into(),
                },
            ],
        };
        s.banner = state::Banner::OperationInProgress {
            title: "Merge in progress".into(),
            subtitle: "Resolve 2 conflicted files before committing the merge.".into(),
            conflict_count: 2,
        };
        s.dialog = Dialog::MergeConflicts;
    }),
    ("settings", |s| {
        s.load_demo_fixture(true);
        s.dialog = Dialog::Preferences { tab: SettingsTab::Appearance };
    }),
    ("stash-diff", |s| {
        s.load_demo_fixture(true);
        s.viewing_stash = true;
        s.active_stash_file = Some("apps/desktop/src/theme.rs".into());
    }),
    ("shortcuts", |s| {
        s.load_demo_fixture(true);
        s.dialog = Dialog::KeyboardShortcuts;
    }),
    // What rune.recipes shows (its stills), in the dark and light appearances: the demo
    // repository the browser build runs on.
    ("web", |s| {
        demo::web(s, true);
    }),
    ("web-light", |s| {
        demo::web(s, false);
    }),
];

#[cfg(not(target_arch = "wasm32"))]
fn init() -> AppState {
    AppState::new_empty()
}

#[cfg(not(target_arch = "wasm32"))]
fn setup(s: &mut AppState, waker: Waker) {
    if !s.fixture_mode {
        worker::start_worker(s, waker);
        let initial_path = rune::extra_args()
            .first()
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::current_dir().ok());
        s.send_bg(BgCommand::BootstrapApp { initial_path });
    }
}

fn poll(s: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    worker::drain_events(s, t, tx)
}

/// An app command, reachable from the native menu bar (macOS) and its keyboard shortcut (every
/// platform). Both go through [`run_command`], so a shortcut and its menu item always agree.
// The browser has no menu bar, so the menu-only commands (About, New Worktree…, Repository
// Settings…, Discard All Changes…) are never asked for there.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppCommand {
    About,
    Preferences,
    NewRepository,
    AddLocalRepository,
    CloneRepository,
    ShowChanges,
    ShowHistory,
    ShowRepositoryList,
    ShowBranchesList,
    ShowWorktreesList,
    FilterChangedFiles,
    Push,
    Pull,
    Fetch,
    OpenInEditor,
    OpenInTerminal,
    ViewOnGitHub,
    NewWorktree,
    RepositorySettings,
    NewBranch,
    MergeIntoCurrentBranch,
    StashAllChanges,
    DiscardAllChanges,
    KeyboardShortcuts,
}

/// The command a primary-modifier chord (⌘ on macOS, Ctrl elsewhere) names, as Rune delivers
/// it: `Key::Command` with the key's lowercase character.
fn chord_command(c: char, shift: bool) -> Option<AppCommand> {
    use AppCommand::*;
    Some(match (c, shift) {
        (',', false) => Preferences,
        ('n', false) => NewRepository,
        ('n', true) => NewBranch,
        ('o', false) => AddLocalRepository,
        ('o', true) => CloneRepository,
        ('1', false) => ShowChanges,
        ('2', false) => ShowHistory,
        ('t', false) => ShowRepositoryList,
        ('b', false) => ShowBranchesList,
        ('w', true) => ShowWorktreesList,
        ('f', false) => FilterChangedFiles,
        ('f', true) => Fetch,
        ('p', false) => Push,
        ('p', true) => Pull,
        ('a', true) => OpenInEditor,
        ('g', true) => ViewOnGitHub,
        ('m', true) => MergeIntoCurrentBranch,
        ('s', true) => StashAllChanges,
        ('/', false) | ('?', _) => KeyboardShortcuts,
        _ => return None,
    })
}

/// Runs `command` if it applies to the current state; returns whether it did. Like GitHub
/// Desktop's disabled menu items, nothing runs while a dialog is open.
fn run_command(s: &mut AppState, command: AppCommand) -> bool {
    use AppCommand::*;
    if s.dialog != Dialog::None {
        return false;
    }
    let repo = s.selected_repo();
    let repo_id = repo.map(|r| r.id.clone());
    let has_repo = repo_id.is_some();
    let has_remote = repo.is_some_and(|r| r.remote_url.is_some());
    let has_github = repo.is_some_and(|r| r.github_owner_repo().is_some());
    let has_changes = !s.status.files.is_empty();
    let idle = s.progress.is_none();

    let ran = match command {
        About => {
            s.dialog = Dialog::About;
            true
        }
        Preferences => {
            s.dialog = Dialog::Preferences { tab: SettingsTab::Accounts };
            true
        }
        NewRepository => {
            s.execute_context_action(ContextMenuAction::OpenCreateRepoDialog);
            true
        }
        AddLocalRepository => {
            s.execute_context_action(ContextMenuAction::OpenAddLocalDialog);
            true
        }
        CloneRepository => {
            s.execute_context_action(ContextMenuAction::OpenCloneDialog);
            true
        }
        ShowChanges if has_repo => {
            s.set_tab(SidebarTab::Changes);
            true
        }
        ShowHistory if has_repo => {
            s.set_tab(SidebarTab::History);
            true
        }
        ShowRepositoryList => {
            s.toggle_foldout(Foldout::Repositories);
            true
        }
        ShowBranchesList if has_repo => {
            s.toggle_foldout(Foldout::Branches);
            true
        }
        ShowWorktreesList if has_repo && toolbar::shows_worktrees(s) => {
            s.toggle_foldout(Foldout::Worktrees);
            true
        }
        FilterChangedFiles if has_repo => {
            if s.active_tab == SidebarTab::Changes {
                s.show_changes_filter = !s.show_changes_filter;
                if !s.show_changes_filter {
                    s.changes_filter.clear();
                }
            } else {
                s.set_tab(SidebarTab::Changes);
                s.show_changes_filter = true;
            }
            true
        }
        Push if has_repo && idle => {
            toolbar::push_or_publish(s);
            true
        }
        Pull if has_remote && idle => {
            s.execute_context_action(ContextMenuAction::PullOrigin);
            true
        }
        Fetch if has_remote && idle => {
            s.execute_context_action(ContextMenuAction::FetchOrigin);
            true
        }
        OpenInEditor if has_repo => {
            if let (Some(path), Some(editor)) = (s.active_repo_path(), s.selected_editor().cloned())
                && let Err(err) = persist::open_in_editor(&editor, &path)
            {
                s.push_toast(format!("Couldn't open {}: {err}", editor.name), true);
            }
            true
        }
        OpenInTerminal if has_repo => {
            if let (Some(path), Some(shell)) = (s.active_repo_path(), s.selected_shell().cloned())
                && let Err(err) = persist::open_in_shell(&shell, &path)
            {
                s.push_toast(format!("Couldn't open {}: {err}", shell.name), true);
            }
            true
        }
        ViewOnGitHub if has_github => {
            s.execute_context_action(ContextMenuAction::ViewRepoOnGitHub);
            true
        }
        NewWorktree => match repo_id {
            Some(id) => {
                s.execute_context_action(ContextMenuAction::NewWorktreeForRepo(id));
                true
            }
            None => false,
        },
        RepositorySettings => match repo_id {
            Some(id) => {
                s.execute_context_action(ContextMenuAction::OpenRepositorySettings(id));
                true
            }
            None => false,
        },
        NewBranch if has_repo => {
            s.clear_modal_fields();
            s.dialog = Dialog::CreateBranch { from_commit: None, use_default_branch: false };
            true
        }
        MergeIntoCurrentBranch if has_repo => {
            s.merge_preview = None;
            s.dialog = Dialog::MergeOrRebase {
                mode: MergeDialogMode::Merge,
                selected_branch: None,
            };
            true
        }
        StashAllChanges if has_repo && has_changes && idle && !s.stash_in_flight => {
            s.execute_context_action(ContextMenuAction::StashAllChanges);
            true
        }
        DiscardAllChanges if has_repo && has_changes => {
            s.execute_context_action(ContextMenuAction::DiscardAllChanges);
            true
        }
        KeyboardShortcuts => {
            s.dialog = Dialog::KeyboardShortcuts;
            true
        }
        _ => false,
    };
    if ran && s.dialog != Dialog::None {
        s.foldout = Foldout::None;
        s.context_menu = None;
        s.diff_options_open = false;
    }
    ran
}

/// A native menu item for a command in `menu` (`None` is the app menu), with its key
/// equivalent shown beside it. The window sees the chord first (`keys_first`), so text fields
/// keep their keys and `on_key` runs the same command; the item runs only when nothing took the
/// key, or when it's picked.
#[cfg(not(target_arch = "wasm32"))]
fn command_item(
    title: &str,
    id: &str,
    menu: Option<&str>,
    keys: Option<&str>,
    action: fn(&mut AppState, &mut Tx),
) -> MenuItem<AppState> {
    let mut item = MenuItem::new(title, action).id(id);
    if let Some(menu) = menu {
        item = item.menu(menu);
    }
    if let Some(shortcut) = keys.and_then(|k| k.parse::<Shortcut>().ok()) {
        item = item.key_equivalent(shortcut).keys_first();
    }
    item
}

/// GitHub Desktop's macOS menu bar. Elsewhere Rune reports native menus as unsupported and the
/// same commands stay reachable through `on_key`; headless runs can still fire them by id.
#[cfg(not(target_arch = "wasm32"))]
fn with_menus(app: App<AppState>) -> App<AppState> {
    let items = [
        MenuItem::about("About Graft", |s, _| {
            run_command(s, AppCommand::About);
        }),
        command_item("Settings…", "app.settings", None, Some("mod+comma"), |s, _| {
            run_command(s, AppCommand::Preferences);
        }),
        command_item("New Repository…", "file.new-repository", Some("File"), Some("mod+n"), |s, _| {
            run_command(s, AppCommand::NewRepository);
        }),
        command_item("Add Local Repository…", "file.add-local", Some("File"), Some("mod+o"), |s, _| {
            run_command(s, AppCommand::AddLocalRepository);
        }),
        command_item("Clone Repository…", "file.clone", Some("File"), Some("mod+shift+o"), |s, _| {
            run_command(s, AppCommand::CloneRepository);
        }),
        command_item("Show Changes", "view.changes", Some("View"), Some("mod+1"), |s, _| {
            run_command(s, AppCommand::ShowChanges);
        }),
        command_item("Show History", "view.history", Some("View"), Some("mod+2"), |s, _| {
            run_command(s, AppCommand::ShowHistory);
        }),
        MenuItem::separator().menu("View"),
        command_item("Show Repository List", "view.repositories", Some("View"), Some("mod+t"), |s, _| {
            run_command(s, AppCommand::ShowRepositoryList);
        }),
        command_item("Show Branches List", "view.branches", Some("View"), Some("mod+b"), |s, _| {
            run_command(s, AppCommand::ShowBranchesList);
        }),
        command_item("Show Worktrees List", "view.worktrees", Some("View"), Some("mod+shift+w"), |s, _| {
            run_command(s, AppCommand::ShowWorktreesList);
        }),
        MenuItem::separator().menu("View"),
        command_item("Filter Changed Files", "view.filter-changes", Some("View"), Some("mod+f"), |s, _| {
            run_command(s, AppCommand::FilterChangedFiles);
        }),
        command_item("Push", "repository.push", Some("Repository"), Some("mod+p"), |s, _| {
            run_command(s, AppCommand::Push);
        }),
        command_item("Pull", "repository.pull", Some("Repository"), Some("mod+shift+p"), |s, _| {
            run_command(s, AppCommand::Pull);
        }),
        command_item("Fetch", "repository.fetch", Some("Repository"), Some("mod+shift+f"), |s, _| {
            run_command(s, AppCommand::Fetch);
        }),
        MenuItem::separator().menu("Repository"),
        command_item(
            "Open in External Editor",
            "repository.open-editor",
            Some("Repository"),
            Some("mod+shift+a"),
            |s, _| {
                run_command(s, AppCommand::OpenInEditor);
            },
        ),
        command_item("Open in Terminal", "repository.open-terminal", Some("Repository"), Some("ctrl+backquote"), |s, _| {
            run_command(s, AppCommand::OpenInTerminal);
        }),
        command_item("View on GitHub", "repository.view-on-github", Some("Repository"), Some("mod+shift+g"), |s, _| {
            run_command(s, AppCommand::ViewOnGitHub);
        }),
        MenuItem::separator().menu("Repository"),
        command_item("New Worktree…", "repository.new-worktree", Some("Repository"), None, |s, _| {
            run_command(s, AppCommand::NewWorktree);
        }),
        command_item("Repository Settings…", "repository.settings", Some("Repository"), None, |s, _| {
            run_command(s, AppCommand::RepositorySettings);
        }),
        command_item("New Branch…", "branch.new", Some("Branch"), Some("mod+shift+n"), |s, _| {
            run_command(s, AppCommand::NewBranch);
        }),
        command_item(
            "Merge into Current Branch…",
            "branch.merge",
            Some("Branch"),
            Some("mod+shift+m"),
            |s, _| {
                run_command(s, AppCommand::MergeIntoCurrentBranch);
            },
        ),
        MenuItem::separator().menu("Branch"),
        command_item("Stash All Changes", "branch.stash-all", Some("Branch"), Some("mod+shift+s"), |s, _| {
            run_command(s, AppCommand::StashAllChanges);
        }),
        command_item("Discard All Changes…", "branch.discard-all", Some("Branch"), None, |s, _| {
            run_command(s, AppCommand::DiscardAllChanges);
        }),
        command_item("Keyboard Shortcuts", "help.shortcuts", Some("Help"), Some("mod+slash"), |s, _| {
            run_command(s, AppCommand::KeyboardShortcuts);
        }),
    ];
    items
        .into_iter()
        .fold(app.standard_menus(), |app, item| app.menu_item(item))
}

fn on_key(s: &mut AppState, key: &KeyEvent, tx: &mut Tx) -> bool {
    let shift = key.mods.shift;
    // ⌥ and, on macOS, ⌃ chords belong to the system (⌃⌘F is Enter Full Screen).
    let foreign = key.mods.alt || (cfg!(target_os = "macos") && key.mods.ctrl);
    match &key.key {
        Key::Escape => s.close_overlays(),
        Key::Command('z') if !shift && !foreign => {
            // Undo the last commit, as GitHub Desktop's banner does. A focused text field has
            // already had ⌘Z for its own undo.
            if !tx.key_repeat()
                && !s.undo_in_flight
                && s.progress.is_none()
                && s.undo_commit.is_some()
                && s.active_tab == SidebarTab::Changes
                && s.dialog == Dialog::None
                && s.foldout == Foldout::None
            {
                s.execute_context_action(ContextMenuAction::UndoCommit);
                return true;
            }
            false
        }
        // Ctrl+` opens the terminal: on macOS it arrives as text with ⌃ held, elsewhere Ctrl is
        // the primary modifier and it arrives as a command chord.
        Key::Command('`') if !cfg!(target_os = "macos") && !shift && !key.mods.alt => {
            tx.key_repeat() || run_command(s, AppCommand::OpenInTerminal)
        }
        Key::Text(t_str) if key.mods.ctrl && t_str == "`" => {
            tx.key_repeat() || run_command(s, AppCommand::OpenInTerminal)
        }
        Key::Command(c) if !foreign => match chord_command(*c, shift) {
            // A held chord fires once; its repeats are swallowed so the menu item doesn't fire.
            Some(_) if tx.key_repeat() => true,
            Some(command) => run_command(s, command),
            None => false,
        },
        Key::Enter if key.mods.cmd => {
            if s.active_tab == SidebarTab::Changes
                && s.dialog == Dialog::None
                && s.foldout == Foldout::None
                && s.context_menu.is_none()
                && !s.diff_options_open
                && s.can_commit()
            {
                s.trigger_commit();
                return true;
            }
            false
        }
        _ => false,
    }
}

fn sidebar_tab_bar(s: &AppState, t: &theme::GitTheme) -> El {
    let changes_selected = s.active_tab == SidebarTab::Changes;
    let history_selected = s.active_tab == SidebarTab::History;
    let count = s.status.files.len();

    let tab_item = |key: &str, label: &str, badge: Option<usize>, selected: bool, target: SidebarTab| -> El {
        let mut inner = row()
            .center()
            .gap(6.0)
            .child(
                text(label)
                    .font(if selected { FONT_UI_SEMIBOLD } else { theme::FONT_UI })
                    .color(if selected { t.text } else { t.text_secondary }),
            );
        if let Some(n) = badge
            && n > 0 {
                inner = inner.child(
                    row()
                        .h(16.0)
                        .px(6.0)
                        .center()
                        .radius(8.0)
                        .fill(t.tab_count_bg)
                        .child(text(n.to_string()).font(FONT_SM_SEMIBOLD).color(t.text)),
                );
            }
        let bar = el()
            .key(format!("{key}-bar"))
            .w_full()
            .h(if selected { 3.0 } else { 0.0 })
            .fill(t.tab_active_bar)
            .motion(SPRING_TAB);

        col()
            .key(key)
            .grow(1.0)
            .h(TAB_BAR_HEIGHT)
            .fill(t.tab_bg)
            .hover_fill(t.tab_hover_bg)
            .hover_motion(HOVER_IN, HOVER_OUT)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| s.set_tab(target))
            .child(row().grow(1.0).w_full().center().child(inner))
            .child(bar)
    };

    row()
        .key("sidebar-tab-bar")
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(tab_item("tab-changes", "Changes", Some(count), changes_selected, SidebarTab::Changes))
        .child(theme::v_divider(t))
        .child(tab_item("tab-history", "History", None, history_selected, SidebarTab::History))
}

fn empty_no_repositories(t: &theme::GitTheme) -> El {
    col()
        .key("no-repositories")
        .w_full()
        .grow(1.0)
        .center()
        .gap(16.0)
        .fill(t.bg)
        .child(rune::icon(&icons::REPO, 44.0).color(t.text_muted))
        .child(text("Let's get started!").font(theme::FONT_LG).color(t.text))
        .child(
            text("Add a local Git repository, clone one from GitHub, or create a new repository.")
                .font(theme::FONT_UI)
                .color(t.text_secondary),
        )
        .child(
            row()
                .gap(10.0)
                .child(theme::primary_button(
                    t,
                    "empty-clone",
                    "Clone a repository…",
                    true,
                    |s: &mut AppState, _| s.execute_context_action(ContextMenuAction::OpenCloneDialog),
                ))
                .child(theme::secondary_button(
                    t,
                    "empty-create",
                    "Create a new repository…",
                    true,
                    |s: &mut AppState, _| s.execute_context_action(ContextMenuAction::OpenCreateRepoDialog),
                ))
                .child(theme::secondary_button(
                    t,
                    "empty-add",
                    "Add an existing repository…",
                    true,
                    |s: &mut AppState, _| s.execute_context_action(ContextMenuAction::OpenAddLocalDialog),
                )),
        )
}

/// The sidebar pane for `tab` enters from, and leaves toward, its own tab's side: Changes on
/// the left, History on the right. Switching to History slides Changes out to the left while
/// History comes in from the right (and the reverse), and the outgoing pane has faded before
/// the incoming one shows, so they never draw over each other. Each pane's direction is fixed,
/// so the exit never depends on a direction captured before the switch.
fn tab_pane_transition(tab: SidebarTab) -> Transition {
    let side = match tab {
        SidebarTab::Changes => -18.0,
        SidebarTab::History => 18.0,
    };
    let slide = Transition::offset(side, 0.0).combined(Transition::opacity());
    let mut transition = Transition::asymmetric(slide, slide);
    transition.insertion.opacity_window = (0.45, 1.0);
    transition.removal.opacity_window = (0.30, 1.0);
    transition
}

/// GitHub Desktop's 28px titlebar strip above the toolbar on macOS and Windows: it holds the
/// traffic lights (or Rune's caption buttons) and moves the window. The title is centred in the
/// window and kept clear of the controls at both ends.
fn titlebar_strip(s: &AppState, t: &theme::GitTheme, cx: &Cx<AppState>) -> Option<El> {
    let height = theme::titlebar_strip_height();
    if height <= 0.0 {
        return None;
    }
    let insets = cx.chrome_insets();
    let clear = insets.leading.max(insets.trailing);
    let title = match s.selected_repo() {
        Some(repo) => format!("{} — Graft", repo.display_name()),
        None => "Graft".to_string(),
    };
    Some(
        row()
            .key("titlebar-strip")
            .w_full()
            .h(height)
            .px(clear)
            .center()
            .fill(t.toolbar_bg)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.toolbar_border)
            .window_drag()
            .child(
                text(title)
                    .font(FONT_SM_MEDIUM)
                    .color(t.toolbar_secondary)
                    .truncate(),
            ),
    )
}

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    // Web-style focus: every button, tab and checkbox is a Tab stop and takes focus on click.
    cx.web_focus();
    let t = s.theme();
    let inset = cx.titlebar_inset();

    let strip = titlebar_strip(s, &t, cx);
    let top_bar = toolbar::view(s, &t, inset);

    let main_body = if s.selected_repo().is_none() {
        empty_no_repositories(&t)
    } else {
        let sidebar_content = match s.active_tab {
            SidebarTab::Changes => changes::sidebar(s, &t)
                .key("sidebar-changes-pane")
                .transition(tab_pane_transition(SidebarTab::Changes))
                .transition_motion(SPRING_TAB, SPRING_TAB),
            SidebarTab::History => history::sidebar(s, &t)
                .key("sidebar-history-pane")
                .transition(tab_pane_transition(SidebarTab::History))
                .transition_motion(SPRING_TAB, SPRING_TAB),
        };

        let sidebar = col()
            .key("repository-sidebar")
            .w(s.sidebar_width)
            .h_full()
            .shrink()
            .fill(t.box_bg)
            .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
            .clip_rounded(0.0)
            .child(sidebar_tab_bar(s, &t))
            .child(sidebar_content.grow(1.0).min_h(0.0).w_full());

        let resize_handle = el()
            .key("sidebar-resize-grip")
            .w(4.0)
            .h_full()
            .cursor(Cursor::ResizeColumn)
            .hover_fill(t.accent.alpha(0.35))
            .on_drag(|s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
                // `drag.x` is in the 4px grip's own coordinates, so the width follows the
                // pointer's travel from the width the press started at.
                match drag.phase {
                    Phase::Down => {
                        drag.data = s.sidebar_width;
                        s.dragging_sidebar_resize = true;
                    }
                    Phase::Move => {
                        let next = (drag.data + drag.dx).clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W);
                        if (next - s.sidebar_width).abs() > 0.5 {
                            s.sidebar_width = next;
                            tx.instant();
                        }
                    }
                    Phase::Up => {
                        s.dragging_sidebar_resize = false;
                        if drag.cancelled() {
                            s.sidebar_width = drag.data;
                            return;
                        }
                        s.store.prefs.sidebar_width = s.sidebar_width.round() as u32;
                        s.save_prefs();
                    }
                }
            });

        let right_pane = match s.active_tab {
            SidebarTab::Changes => {
                if s.viewing_stash || !s.status.files.is_empty() {
                    diff_view::changes_diff_pane(s, &t)
                } else {
                    changes::no_changes_view(s, &t)
                }
            }
            SidebarTab::History => history::detail_pane(s, &t),
        };

        row()
            .key("repository-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(t.bg)
            .child(sidebar)
            .child(resize_handle)
            .child(right_pane.grow(1.0).min_w(0.0).h_full())
    };

    let mut shell = col().key("app-shell").w_full().h_full().fill(t.bg);
    if let Some(strip) = strip {
        shell = shell.child(strip);
    }
    shell = shell.child(top_bar);

    if let Some(banner) = dialogs::banner_view(s, &t) {
        shell = shell.child(banner);
    }
    shell = shell.child(main_body);

    let mut root = el()
        .key("graft-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(shell);

    if let Some(foldout) = foldouts::view(s, &t, inset) {
        root = root.child(foldout);
    }
    if let Some(dialog) = dialogs::dialog_overlay(s, &t) {
        root = root.child(dialog);
    }
    if let Some(menu) = dialogs::context_menu_overlay(s, &t) {
        root = root.child(menu);
    }
    if let Some(toasts) = dialogs::toast_overlay(s, &t) {
        root = root.child(toasts);
    }

    root
}

/// Graft in a window (`main.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    rune::set_app_id("dev.vogel.graft");
    let spec = AppSpec::<AppState> {
        min_size: Some(MIN_SIZE),
        scenes: SCENES,
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Graft", SIZE, init, view)
    };
    let app = App::new(spec);
    // macOS: full-size content with drag regions and the traffic lights centred in the 28px
    // strip. Windows: Rune's custom frame with its caption buttons in the strip, no native title
    // bar. Linux keeps the native frame, as GitHub Desktop does.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let app = app.titlebar(rune::Titlebar::new(theme::TITLEBAR_HEIGHT));
    with_menus(app).run();
}
