//! Exact 50px GitHub Desktop top toolbar:
//! Current Repository | Worktree (when present) | Current Branch + PR/CI | Fetch/Pull/Push/Publish,
//! plus the app's quick actions. The window's own controls live in the 28px titlebar strip above
//! it (macOS traffic lights, Rune's Windows caption buttons) or in the native frame (Linux), so
//! the toolbar starts flush at the window's left edge.

use git_core::CheckStatus;
use git_core::history::format_timestamp;
use git_core::persist;
use rune::{Cursor, El, Icon, PointerPress, Tx, col, el, icon, row, text};

use crate::icons;
use crate::state::{
    AppState, BgCommand, ContextMenuAction, ContextMenuItem, ContextMenuState, Dialog, DragState,
    Foldout, SettingsTab,
};
use crate::theme::{
    FONT_SM, FONT_SM_NUM, FONT_UI_SEMIBOLD, FONT_XS, GitTheme, HOVER_IN, HOVER_OUT, RADIUS,
    SPACING, TOOLBAR_HEIGHT,
};

/// Narrowest the repository segment gets before the sidebar divider stops lining up with it.
const REPO_BUTTON_MIN_W: f32 = 120.0;
/// GitHub Desktop's worktree dropdown, branch dropdown (widened to fit the PR badge) and
/// push/pull button plus its dropdown arrow, sized so the whole bar fits a 900px window.
pub const WORKTREE_BUTTON_W: f32 = 185.0;
pub const BRANCH_BUTTON_W: f32 = 240.0;
const SYNC_BUTTON_W: f32 = 215.0;
const SYNC_ARROW_W: f32 = 34.0;
const ICON_BUTTON_SIZE: f32 = 30.0;

/// Width of the repository segment: it starts flush at the window's left edge and ends exactly
/// at the sidebar's right edge, so the sidebar divider runs straight up through the toolbar.
/// The titlebar inset is ignored: the window's controls sit in the titlebar strip above.
pub fn repo_button_width(s: &AppState, _inset: f32) -> f32 {
    s.sidebar_width.max(REPO_BUTTON_MIN_W)
}

/// Whether the toolbar shows the worktree segment (a repository with linked worktrees).
pub fn shows_worktrees(s: &AppState) -> bool {
    s.worktrees.len() > 1
}

/// Left edge and width of the toolbar segment a foldout hangs from. The repository and worktree
/// segments never shrink, so these stay exact at every window width. The worktree segment only
/// exists with linked worktrees; without them its frame is empty.
pub fn segment_frame(s: &AppState, inset: f32, foldout: Foldout) -> (f32, f32) {
    let repo_w = repo_button_width(s, inset);
    let worktree_w = if shows_worktrees(s) {
        WORKTREE_BUTTON_W
    } else {
        0.0
    };
    match foldout {
        Foldout::None => (0.0, 0.0),
        Foldout::Repositories => (0.0, repo_w),
        Foldout::Worktrees if shows_worktrees(s) => (repo_w, WORKTREE_BUTTON_W),
        Foldout::Worktrees => (0.0, 0.0),
        Foldout::Branches => (repo_w + worktree_w, BRANCH_BUTTON_W),
    }
}

/// The network action the right-hand split button performs in its current state.
#[derive(Clone, Copy)]
enum SyncAction {
    PublishRepository,
    PublishBranch,
    Pull,
    Push,
    Fetch,
}

impl SyncAction {
    fn current(s: &AppState) -> Self {
        let Some(repo) = s.selected_repo() else {
            return Self::Fetch;
        };
        if repo.remote_url.is_none() {
            return Self::PublishRepository;
        }
        if s.status.upstream.is_none() {
            return Self::PublishBranch;
        }
        if s.status.ahead_behind.behind > 0 {
            Self::Pull
        } else if s.status.ahead_behind.ahead > 0 {
            Self::Push
        } else {
            Self::Fetch
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::PublishRepository => "Publish repository",
            Self::PublishBranch => "Publish branch",
            Self::Pull => "Pull origin",
            Self::Push => "Push origin",
            Self::Fetch => "Fetch origin",
        }
    }

    fn glyph(self) -> &'static Icon {
        match self {
            Self::PublishRepository | Self::PublishBranch => &icons::CLOUD_UPLOAD,
            Self::Pull => &icons::ARROW_DOWN,
            Self::Push => &icons::ARROW_UP,
            Self::Fetch => &icons::SYNC,
        }
    }

    fn shows_counts(self) -> bool {
        matches!(self, Self::Pull | Self::Push)
    }

    fn shows_last_fetched(self) -> bool {
        matches!(self, Self::Pull | Self::Push | Self::Fetch)
    }
}

pub fn view(s: &AppState, t: &GitTheme, titlebar_inset: f32) -> El {
    // The window's controls sit in the titlebar strip above the toolbar (or the native frame),
    // so "Current repository" starts flush at x = 0 across the full sidebar width.
    let repo = s.selected_repo();
    let repo_active = s.foldout == Foldout::Repositories;
    let repo_glyph = if repo.is_some_and(|r| r.is_private) {
        &icons::LOCK
    } else if repo.is_some_and(|r| r.is_fork) {
        &icons::REPO_FORKED
    } else {
        &icons::REPO
    };

    let repo_button = toolbar_button(
        t,
        "toolbar-repository",
        repo_button_width(s, titlebar_inset),
        repo_active,
    )
    .on_press(|s: &mut AppState| s.toggle_foldout(Foldout::Repositories))
    .on_secondary_press(|s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
        if let Some(menu) = repository_menu(s, press.x, press.y) {
            s.context_menu = Some(menu);
        }
    })
    .child(segment_icon(t, repo_glyph, repo_active))
    .child(toolbar_text(
        t,
        "Current repository",
        repo.map(|r| r.display_name()).unwrap_or_default(),
        repo_active,
    ))
    .child(chevron(t, repo_active));

    let worktree_button = shows_worktrees(s).then(|| {
        let active = s.foldout == Foldout::Worktrees;
        toolbar_button(t, "toolbar-worktree", WORKTREE_BUTTON_W, active)
            .on_press(|s: &mut AppState| s.toggle_foldout(Foldout::Worktrees))
            .child(segment_icon(t, &icons::WORKTREE, active))
            .child(toolbar_text(
                t,
                "Current worktree",
                active_worktree_name(s),
                active,
            ))
            .child(chevron(t, active))
    });

    let branch_active = s.foldout == Foldout::Branches;
    let branch_drag_target = matches!(
        &s.drag,
        DragState::HistoryCommits {
            hover_branch_target: true,
            ..
        }
    );
    let mut branch_button = toolbar_button(t, "toolbar-branch", BRANCH_BUTTON_W, branch_active)
        .shrink()
        .on_press(|s: &mut AppState| s.toggle_foldout(Foldout::Branches))
        .child(segment_icon(t, &icons::GIT_BRANCH, branch_active))
        .child(toolbar_text(
            t,
            "Current branch",
            s.current_branch_name(),
            branch_active,
        ));
    if let Some(pr) = s.active_pr() {
        branch_button = branch_button.child(pr_pill(t, pr.number, pr.ci_status));
    }
    branch_button = branch_button.child(chevron(t, branch_active));
    if branch_drag_target {
        branch_button = branch_button
            .fill(t.accent.mix(t.toolbar_bg, 0.82))
            .border(1.0, t.accent);
    }

    let mut bar = row()
        .key("toolbar")
        .w_full()
        .h(TOOLBAR_HEIGHT)
        .min_w(0.0)
        .fill(t.toolbar_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.toolbar_border)
        .child(repo_button);
    if let Some(worktree_button) = worktree_button {
        bar = bar.child(worktree_button);
    }
    bar.child(branch_button)
        .child(sync_button(s, t))
        .child(sync_arrow(t))
        .child(
            row()
                .key("toolbar-drag-spacer")
                .h_full()
                .grow(1.0)
                .min_w(0.0)
                .window_drag(),
        )
        .child(right_actions(t))
        .pr(8.0)
}

fn sync_button(s: &AppState, t: &GitTheme) -> El {
    let action = SyncAction::current(s);
    let progress = s.progress.as_ref();
    let glyph = if progress.is_some() {
        &icons::SYNC
    } else {
        action.glyph()
    };
    let title = progress
        .map(|p| p.title.clone())
        .unwrap_or_else(|| action.title().to_string());
    let description = match progress {
        Some(p) if !p.description.is_empty() => Some(p.description.clone()),
        Some(_) => None,
        None if action.shows_last_fetched() => last_fetched(s),
        None => None,
    };

    let mut sync_text = col().grow(1.0).min_w(0.0).child(
        text(title)
            .font(FONT_UI_SEMIBOLD)
            .color(t.toolbar_text)
            .truncate(),
    );
    if let Some(description) = description {
        sync_text = sync_text.child(
            text(description)
                .font(FONT_SM)
                .color(t.toolbar_secondary)
                .truncate(),
        );
    }
    let mut content = row()
        .key("toolbar-sync-content")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .px(SPACING)
        .gap(SPACING)
        .center_y()
        .child(icon(glyph, 16.0).color(t.toolbar_text))
        .child(sync_text);
    if progress.is_none() && action.shows_counts() {
        content = content.child(ahead_behind_badge(
            t,
            s.status.ahead_behind.ahead,
            s.status.ahead_behind.behind,
        ));
    }

    let mut button = col()
        .key("toolbar-sync")
        .h_full()
        .w(SYNC_BUTTON_W)
        .shrink()
        .min_w(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.toolbar_border)
        .fill(t.toolbar_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(content);
    if let Some(progress) = progress {
        let fraction = progress.fraction.unwrap_or(0.5).clamp(0.0, 1.0);
        button = button.child(
            el().key("toolbar-sync-progress")
                .h(2.0)
                .w_frac(fraction)
                .fill(t.accent)
                .motion(crate::theme::SPRING_PANEL),
        );
    } else if s.selected_repo().is_some() {
        button = button
            .cursor(Cursor::Pointer)
            .hover_fill(t.toolbar_hover_bg)
            .on_press(move |s: &mut AppState| perform(s, action));
    }
    button
}

fn sync_arrow(t: &GitTheme) -> El {
    row()
        .key("toolbar-sync-menu")
        .h_full()
        .w(SYNC_ARROW_W)
        .center()
        .border_sides([0.0, 1.0, 0.0, 0.0], t.toolbar_border)
        .fill(t.toolbar_bg)
        .hover_fill(t.toolbar_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            if let Some(point) = tx.press_point() {
                let menu = sync_menu(s, point.window_x, point.window_y);
                s.foldout = Foldout::None;
                s.context_menu = Some(menu);
            }
        })
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(t.toolbar_secondary))
}

fn right_actions(t: &GitTheme) -> El {
    row()
        .key("toolbar-right-actions")
        .h_full()
        .gap(2.0)
        .center_y()
        .child(
            quick_action(t, "toolbar-open-editor", &icons::CODE).on_press(|s: &mut AppState| {
                if let (Some(path), Some(editor)) =
                    (s.active_repo_path(), s.selected_editor().cloned())
                    && let Err(err) = persist::open_in_editor(&editor, &path)
                {
                    s.push_toast(format!("Couldn't open {}: {err}", editor.name), true);
                }
            }),
        )
        .child(
            quick_action(t, "toolbar-open-terminal", &icons::TERMINAL).on_press(
                |s: &mut AppState| {
                    if let (Some(path), Some(shell)) =
                        (s.active_repo_path(), s.selected_shell().cloned())
                        && let Err(err) = persist::open_in_shell(&shell, &path)
                    {
                        s.push_toast(format!("Couldn't open {}: {err}", shell.name), true);
                    }
                },
            ),
        )
        .child(
            quick_action(t, "toolbar-settings", &icons::GEAR).on_press(|s: &mut AppState| {
                s.foldout = Foldout::None;
                s.dialog = Dialog::Preferences {
                    tab: SettingsTab::Accounts,
                };
            }),
        )
}

/// A toolbar segment: full height, 10px padding, a 1px divider on its right edge. The open
/// segment takes the foldout's own fill so it reads as one surface with the panel below it.
fn toolbar_button(t: &GitTheme, key: &str, width: f32, active: bool) -> El {
    let mut button = row()
        .key(key)
        .h_full()
        .w(width)
        .min_w(0.0)
        .px(SPACING)
        .gap(SPACING)
        .center_y()
        .border_sides([0.0, 1.0, 0.0, 0.0], t.toolbar_border)
        .fill(if active {
            t.toolbar_active_bg
        } else {
            t.toolbar_bg
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer);
    if !active {
        button = button.hover_fill(t.toolbar_hover_bg);
    }
    button
}

fn segment_icon(t: &GitTheme, glyph: &'static Icon, active: bool) -> El {
    icon(glyph, 16.0).color(if active {
        t.toolbar_active_text
    } else {
        t.toolbar_text
    })
}

fn chevron(t: &GitTheme, active: bool) -> El {
    icon(&icons::CHEVRON_DOWN, 12.0).color(if active {
        t.toolbar_active_text
    } else {
        t.toolbar_secondary
    })
}

fn toolbar_text(t: &GitTheme, label: &str, value: &str, active: bool) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label)
                .font(FONT_SM)
                .color(t.toolbar_secondary)
                .truncate(),
        )
        .child(
            text(value)
                .font(FONT_UI_SEMIBOLD)
                .color(if active {
                    t.toolbar_active_text
                } else {
                    t.toolbar_text
                })
                .truncate(),
        )
}

fn quick_action(t: &GitTheme, key: &str, glyph: &'static Icon) -> El {
    el().key(key)
        .size(ICON_BUTTON_SIZE, ICON_BUTTON_SIZE)
        .center()
        .radius(RADIUS)
        .hover_fill(t.toolbar_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .child(
            icon(glyph, 16.0)
                .color(t.toolbar_secondary)
                .group_color(t.toolbar_text),
        )
        .hover_group()
}

/// GitHub Desktop's PR badge: #number with the combined CI status, opening the checks popover.
fn pr_pill(t: &GitTheme, number: u64, status: Option<CheckStatus>) -> El {
    let mut pill = row()
        .key("toolbar-pr")
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(10.0)
        .fill(t.toolbar_badge_bg)
        .cursor(Cursor::Pointer)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .hover_fill(t.toolbar_badge_bg.mix(t.toolbar_text, 0.08))
        .on_press(move |s: &mut AppState| {
            s.foldout = Foldout::None;
            s.dialog = Dialog::PrChecks { pr_number: number };
        })
        .child(
            text(format!("#{number}"))
                .font(FONT_SM_NUM)
                .color(t.toolbar_text),
        );
    if let Some(status) = status {
        pill = pill.child(icon(t.check_icon(status), 12.0).color(t.check_color(status)));
    }
    pill
}

/// GitHub Desktop's ahead/behind pill: 13px tall, semicircle ends, tabular counts.
fn ahead_behind_badge(t: &GitTheme, ahead: u32, behind: u32) -> El {
    let mut badge = row()
        .h(14.0)
        .px(6.0)
        .gap(5.0)
        .center()
        .radius(7.0)
        .fill(t.toolbar_badge_bg);
    for (count, arrow) in [(behind, &icons::ARROW_DOWN), (ahead, &icons::ARROW_UP)] {
        if count > 0 {
            badge = badge.child(
                row()
                    .gap(2.0)
                    .center_y()
                    .child(text(count.to_string()).font(FONT_XS).color(t.toolbar_text))
                    .child(icon(arrow, 10.0).color(t.toolbar_text)),
            );
        }
    }
    badge
}

fn active_worktree_name(s: &AppState) -> &str {
    s.active_worktree_path
        .as_ref()
        .and_then(|path| s.worktrees.iter().find(|w| w.path == *path))
        .or_else(|| s.worktrees.iter().find(|w| w.is_main))
        .or_else(|| s.worktrees.first())
        .map(|w| w.name.as_str())
        .unwrap_or_default()
}

fn last_fetched(s: &AppState) -> Option<String> {
    let epoch = s.selected_repo().and_then(|r| r.last_fetched_epoch)?;
    Some(format!("Last fetched {}", format_timestamp(epoch, false)))
}

/// Opens GitHub Desktop's Publish Repository dialog for the selected repository: fresh fields,
/// the name seeded with the repository's folder name, and private by default.
pub fn open_publish_repository(s: &mut AppState) {
    let name = s.selected_repo().map(|r| r.name.clone()).unwrap_or_default();
    s.clear_modal_fields();
    s.modal_field_1.replace_text(name);
    s.foldout = Foldout::None;
    s.context_menu = None;
    s.dialog = Dialog::PublishRepository { private: true };
}

/// Repository › Push (⌘P): publishes a repository without a remote, sets the upstream of a
/// branch without one, and pushes otherwise.
pub fn push_or_publish(s: &mut AppState) {
    if s.selected_repo().is_some_and(|r| r.remote_url.is_none()) {
        open_publish_repository(s);
        return;
    }
    if let Some(repo_path) = s.active_repo_path() {
        let branch = s.current_branch_name().to_string();
        let set_upstream = s.status.upstream.is_none();
        s.send_bg(BgCommand::Push {
            repo_path,
            branch,
            set_upstream,
            force_with_lease: false,
        });
    }
}

fn perform(s: &mut AppState, action: SyncAction) {
    match action {
        SyncAction::PublishRepository => open_publish_repository(s),
        SyncAction::PublishBranch | SyncAction::Push => {
            if let Some(repo_path) = s.active_repo_path() {
                let branch = s.current_branch_name().to_string();
                s.send_bg(BgCommand::Push {
                    repo_path,
                    branch,
                    set_upstream: matches!(action, SyncAction::PublishBranch),
                    force_with_lease: false,
                });
            }
        }
        SyncAction::Pull => s.execute_context_action(ContextMenuAction::PullOrigin),
        SyncAction::Fetch => s.execute_context_action(ContextMenuAction::FetchOrigin),
    }
}

fn repository_menu(s: &AppState, x: f32, y: f32) -> Option<ContextMenuState> {
    let repo = s.selected_repo()?;
    let id = repo.id.clone();
    let has_alias = repo.alias.is_some();
    let has_github = repo.github_owner_repo().is_some();
    let missing = repo.missing;
    let editor = s.selected_editor().map(|e| e.name.clone());
    let shell = s.selected_shell().map(|e| e.name.clone());

    let items = vec![
        menu_item(
            if has_alias {
                "Change Alias…"
            } else {
                "Create Alias…"
            },
            true,
            false,
            ContextMenuAction::RenameRepoAlias(id.clone()),
        ),
        menu_item(
            "Repository Settings…",
            !missing,
            false,
            ContextMenuAction::OpenRepositorySettings(id.clone()),
        ),
        menu_item(
            "New Worktree…",
            !missing,
            false,
            ContextMenuAction::NewWorktreeForRepo(id.clone()),
        ),
        ContextMenuItem::Separator,
        menu_item(
            "View on GitHub",
            has_github,
            false,
            ContextMenuAction::ViewRepoOnGitHub,
        ),
        menu_item(
            shell
                .as_deref()
                .map(|name| format!("Open in {name}"))
                .unwrap_or_else(|| "Open in Terminal".to_string()),
            shell.is_some() && !missing,
            false,
            ContextMenuAction::OpenRepoInShell(id.clone()),
        ),
        menu_item(
            "Show in Finder",
            !missing,
            false,
            ContextMenuAction::RevealRepo(id.clone()),
        ),
        menu_item(
            editor
                .as_deref()
                .map(|name| format!("Open in {name}"))
                .unwrap_or_else(|| "Open in Editor".to_string()),
            editor.is_some() && !missing,
            false,
            ContextMenuAction::OpenRepoInEditor(id.clone()),
        ),
        ContextMenuItem::Separator,
        menu_item(
            "Remove Repository",
            true,
            true,
            ContextMenuAction::RemoveRepo(id),
        ),
    ];

    Some(ContextMenuState { x, y, items })
}

fn sync_menu(s: &AppState, x: f32, y: f32) -> ContextMenuState {
    let repo = s.selected_repo();
    let has_remote = repo.is_some_and(|r| r.remote_url.is_some());
    let has_github = repo.is_some_and(|r| r.github_owner_repo().is_some());

    ContextMenuState {
        x,
        y,
        items: vec![
            menu_item(
                "Fetch origin",
                has_remote,
                false,
                ContextMenuAction::FetchOrigin,
            ),
            menu_item(
                "Pull origin",
                has_remote,
                false,
                ContextMenuAction::PullOrigin,
            ),
            menu_item(
                "Pull origin with rebase",
                has_remote,
                false,
                ContextMenuAction::PullRebaseOrigin,
            ),
            menu_item(
                "Force push origin",
                has_remote,
                false,
                ContextMenuAction::ForcePushOrigin,
            ),
            ContextMenuItem::Separator,
            menu_item(
                "View on GitHub",
                has_github,
                false,
                ContextMenuAction::ViewRepoOnGitHub,
            ),
            menu_item(
                "Create Issue on GitHub",
                has_github,
                false,
                ContextMenuAction::CreateIssueOnGitHub,
            ),
        ],
    }
}

fn menu_item(
    label: impl Into<String>,
    enabled: bool,
    danger: bool,
    action: ContextMenuAction,
) -> ContextMenuItem {
    ContextMenuItem::Action {
        label: label.into(),
        shortcut: None,
        danger,
        enabled,
        action,
    }
}
