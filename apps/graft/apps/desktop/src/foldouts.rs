//! Slide-down foldouts hanging from their toolbar segments: Repository List (Cmd-T),
//! Worktree List, and Branches / Pull Requests (Cmd-B). Each panel starts on its segment's
//! left divider and shares the open segment's fill, so segment and panel read as one surface.

use std::collections::BTreeMap;
use std::path::PathBuf;

use git_core::history::format_timestamp;
use git_core::{AheadBehind, Branch, BranchKind, PullRequest, RepoId, Repository, WorktreeInfo};
use rune::{Color, Cursor, El, PointerPress, ScrollSpec, Transition, Tx, col, el, icon, row, text};

use crate::icons;
use crate::state::{
    AppState, BranchFoldoutTab, ContextMenuAction, ContextMenuItem, ContextMenuState, Dialog,
    Foldout, MergeDialogMode,
};
use crate::theme::{
    self, CONTROL_HEIGHT, FONT_SM, FONT_SM_NUM, FONT_SM_SEMIBOLD, FONT_UI, FONT_UI_MEDIUM,
    FONT_UI_SEMIBOLD, GitTheme, HOVER_IN, HOVER_OUT, RADIUS, SPACING, SPRING_PANEL, SPRING_POPOVER,
    TAB_BAR_HEIGHT,
};
use crate::toolbar;

const TOP_BAR_HEIGHT: f32 = 46.0;
const GROUP_HEADER_HEIGHT: f32 = 26.0;
const REPO_ROW_HEIGHT: f32 = 30.0;
const BRANCH_ROW_HEIGHT: f32 = 30.0;
/// Two-line rows: 16pt title, 2pt gap, 15pt subtitle, 8pt padding above and below.
const WORKTREE_ROW_HEIGHT: f32 = 49.0;
const PR_ROW_HEIGHT: f32 = 49.0;
const FOOTER_HEIGHT: f32 = 46.0;
const REPO_PANEL_MIN_W: f32 = 280.0;
const WORKTREE_PANEL_W: f32 = 340.0;
const BRANCH_PANEL_W: f32 = 365.0;
const REPO_PANEL_MAX_H: f32 = 540.0;
const WORKTREE_PANEL_MAX_H: f32 = 460.0;
const BRANCH_PANEL_MAX_H: f32 = 560.0;
const MENU_WIDTH: f32 = 220.0;

pub fn view(s: &AppState, t: &GitTheme, _titlebar_inset: f32) -> Option<El> {
    if s.foldout == Foldout::None {
        return None;
    }
    // Without a second worktree there is no worktree segment for its foldout to hang from.
    if s.foldout == Foldout::Worktrees && s.worktrees.len() <= 1 {
        return None;
    }
    let (segment_x, segment_w) = toolbar::segment_frame(s, 0.0, s.foldout);
    // The repository list starts at the window's edge; the others start on the divider
    // left of their segment, so their left hairline continues that divider straight down.
    let (x, panel) = match s.foldout {
        Foldout::None => return None,
        Foldout::Repositories => (0.0, repositories(s, t)),
        Foldout::Worktrees => (segment_x - 1.0, worktrees(s, t)),
        Foldout::Branches => (segment_x - 1.0, branches(s, t)),
    };

    // A 1px bridge over the toolbar's bottom hairline under the open segment (its own right
    // divider excepted) removes the seam between the segment and the panel below it.
    let bridge = el()
        .key("foldout-bridge")
        .absolute(segment_x, -1.0)
        .w((segment_w - 1.0).max(0.0))
        .h(1.0)
        .fill(t.toolbar_active_bg);

    Some(
        el().key("foldout-overlay")
            .absolute(0.0, theme::top_chrome_height())
            .w_full()
            .h_full()
            .fill(t.foldout_scrim)
            .modal(true, |s: &mut AppState| s.foldout = Foldout::None)
            .on_press(|s: &mut AppState| s.foldout = Foldout::None)
            .child(panel.absolute(x, 0.0))
            .child(bridge),
    )
}

/// A foldout panel: the open segment's fill, hairlines on its sides and bottom only (the top
/// is the toolbar's own hairline, bridged under the segment), and Rune's floating drop shadows
/// without their ring.
fn panel(t: &GitTheme, key: &str, width: f32, max_h: f32, height: f32, left_edge: bool) -> El {
    let k = theme::kit(t.dark);
    let mut e = col()
        .key(key)
        .w(width)
        .h(height.min(max_h))
        .max_h(max_h)
        .fill(t.toolbar_active_bg)
        .border_sides([0.0, 1.0, 1.0, if left_edge { 1.0 } else { 0.0 }], t.border)
        .corners([0.0, 0.0, RADIUS, RADIUS])
        .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
        .transition_motion(SPRING_POPOVER, SPRING_PANEL)
        .motion(SPRING_POPOVER)
        // Presses on the panel's own surface must not reach the scrim underneath it.
        .on_press(|_s: &mut AppState| {});
    for shadow in k.elevation.floating.iter().filter(|layer| layer.blur > 0.0) {
        e = e.box_shadow(*shadow);
    }
    e
}

fn scroll_list(key: &str, height: f32, rows: Vec<El>) -> El {
    col()
        .key(key)
        .w_full()
        .h(height.max(0.0))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(rows)
}

/// Filter field plus an action button, GitHub Desktop's foldout header row.
fn top_bar(t: &GitTheme, key: &str, field: El, action: El) -> El {
    row()
        .key(key)
        .w_full()
        .h(TOP_BAR_HEIGHT)
        .px(SPACING)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(field.grow(1.0).min_w(0.0))
        .child(action)
}

/// Selection-aware list row background.
fn list_row(t: &GitTheme, key: String, height: f32, selected: bool) -> El {
    row()
        .key(key)
        .w_full()
        .h(height)
        .px(SPACING)
        .gap(8.0)
        .center_y()
        .fill(if selected {
            t.box_selected_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected {
            t.box_selected_bg
        } else {
            t.hover_overlay
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
}

fn repositories(s: &AppState, t: &GitTheme) -> El {
    let width = s.sidebar_width.max(REPO_PANEL_MIN_W);
    let query = s.repo_filter.text.trim().to_lowercase();

    let mut by_group: BTreeMap<String, Vec<&Repository>> = BTreeMap::new();
    for repo in &s.store.repositories {
        if !query.is_empty() {
            let name = repo.display_name().to_lowercase();
            let path = repo.path.to_string_lossy().to_lowercase();
            if !name.contains(&query) && !path.contains(&query) {
                continue;
            }
        }
        by_group.entry(repo.group_name()).or_default().push(repo);
    }

    // GitHub.com first, enterprise hosts alphabetically, and local repositories last.
    let other = by_group.remove("Other");
    let mut ordered: Vec<(String, Vec<&Repository>)> = Vec::new();
    if let Some(group) = by_group.remove("GitHub.com") {
        ordered.push(("GitHub.com".to_string(), group));
    }
    ordered.extend(by_group);
    if let Some(group) = other {
        ordered.push(("Other".to_string(), group));
    }

    let mut rows = Vec::new();
    let mut content_h = 0.0;
    for (group, repos) in ordered {
        rows.push(group_header(t, &format!("repo-group-{group}"), &group));
        content_h += GROUP_HEADER_HEIGHT;
        for repo in repos {
            rows.push(repo_row(s, t, repo));
            content_h += REPO_ROW_HEIGHT;
        }
    }
    let content_h = content_h + 6.0;
    let list_h = content_h.min(REPO_PANEL_MAX_H - TOP_BAR_HEIGHT);

    let add_menu = vec![
        menu_action(
            "Clone repository…",
            ContextMenuAction::OpenCloneDialog,
            true,
            false,
        ),
        menu_action(
            "Create new repository…",
            ContextMenuAction::OpenCreateRepoDialog,
            true,
            false,
        ),
        menu_action(
            "Add existing repository…",
            ContextMenuAction::OpenAddLocalDialog,
            true,
            false,
        ),
    ];
    let menu_x = width - MENU_WIDTH - SPACING;
    let add = dropdown_button(t, "repo-foldout-add", "Add", move |s: &mut AppState| {
        s.context_menu = Some(ContextMenuState {
            x: menu_x,
            y: theme::top_chrome_height() + TOP_BAR_HEIGHT - 6.0,
            items: add_menu.clone(),
        });
    });
    let filter = theme::input_box(
        t,
        "repo-foldout-filter",
        &s.repo_filter,
        "Filter",
        |s: &mut AppState| &mut s.repo_filter,
    )
    .autofocus();

    panel(
        t,
        "repo-foldout",
        width,
        REPO_PANEL_MAX_H,
        TOP_BAR_HEIGHT + list_h,
        false,
    )
    .child(top_bar(t, "repo-foldout-top", filter, add))
    .child(scroll_list("repo-foldout-list", list_h, rows).pb(6.0))
}

/// A secondary button with a trailing chevron, opening a menu.
fn dropdown_button(
    t: &GitTheme,
    key: &str,
    label: &str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let k = theme::kit(t.dark);
    let b = row()
        .key(key)
        .h(CONTROL_HEIGHT)
        .pl(10.0)
        .pr(7.0)
        .gap(5.0)
        .center()
        .radius(RADIUS)
        .fill(t.secondary_btn_bg)
        .cursor(Cursor::Pointer)
        .hover_fill(t.secondary_btn_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .press_scale(0.98)
        .on_press(on_press)
        .child(text(label.to_string()).font(FONT_UI_MEDIUM).color(t.text))
        .child(icon(&icons::CHEVRON_DOWN, 10.0).color(t.text_secondary));
    k.elevate(b, &k.elevation.button_neutral)
}

fn repo_row(s: &AppState, t: &GitTheme, repo: &Repository) -> El {
    let selected = s.store.selected_repo_id.as_ref() == Some(&repo.id);
    let open_id = repo.id.clone();
    let menu_id = repo.id.clone();
    let glyph = if repo.is_private {
        &icons::LOCK
    } else if repo.is_fork {
        &icons::REPO_FORKED
    } else {
        &icons::REPO
    };

    let mut r = list_row(
        t,
        format!("repo-row-{}", repo.id.0),
        REPO_ROW_HEIGHT,
        selected,
    )
    .cursor(Cursor::Pointer)
    .on_press(move |s: &mut AppState| s.select_repository(open_id.clone()))
    .on_secondary_press(move |s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
        let items = repo_menu(s, menu_id.clone());
        s.context_menu = Some(ContextMenuState {
            x: press.x,
            y: press.y,
            items,
        });
    })
    .child(icon(glyph, 16.0).color(if repo.missing {
        t.text_muted
    } else {
        t.text_secondary
    }))
    .child(
        text(repo.display_name())
            .font(if selected { FONT_UI_SEMIBOLD } else { FONT_UI })
            .color(if repo.missing { t.text_muted } else { t.text })
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );

    if repo.missing {
        r = r.child(icon(&icons::ALERT, 12.0).color(t.warning));
    } else {
        if let Some(counts) = ahead_behind(
            t,
            AheadBehind {
                ahead: repo.cached_ahead,
                behind: repo.cached_behind,
            },
        ) {
            r = r.child(counts);
        }
        if repo.cached_dirty {
            r = r.child(el().size(6.0, 6.0).radius(3.0).fill(t.status_modified));
        }
    }
    r
}

fn repo_menu(s: &AppState, id: RepoId) -> Vec<ContextMenuItem> {
    let editor = s.selected_editor();
    let shell = s.selected_shell();
    vec![
        menu_action(
            &editor
                .map(|e| format!("Open in {}", e.name))
                .unwrap_or_else(|| "Open in editor".to_string()),
            ContextMenuAction::OpenRepoInEditor(id.clone()),
            editor.is_some(),
            false,
        ),
        menu_action(
            &shell
                .map(|e| format!("Open in {}", e.name))
                .unwrap_or_else(|| "Open in shell".to_string()),
            ContextMenuAction::OpenRepoInShell(id.clone()),
            shell.is_some(),
            false,
        ),
        menu_action(
            "Show in file manager",
            ContextMenuAction::RevealRepo(id.clone()),
            true,
            false,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Rename repository…",
            ContextMenuAction::RenameRepoAlias(id.clone()),
            true,
            false,
        ),
        menu_action(
            "Repository Settings…",
            ContextMenuAction::OpenRepositorySettings(id.clone()),
            true,
            false,
        ),
        menu_action(
            "New worktree…",
            ContextMenuAction::NewWorktreeForRepo(id.clone()),
            true,
            false,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Remove repository…",
            ContextMenuAction::RemoveRepo(id),
            true,
            true,
        ),
    ]
}

fn worktrees(s: &AppState, t: &GitTheme) -> El {
    let width = WORKTREE_PANEL_W.max(toolbar::WORKTREE_BUTTON_W + 1.0);
    let query = s.worktree_filter.text.trim().to_lowercase();
    let worktrees: Vec<&WorktreeInfo> = s
        .worktrees
        .iter()
        .filter(|wt| {
            if query.is_empty() {
                return true;
            }
            let path = wt.path.to_string_lossy().to_lowercase();
            let branch = wt.branch.as_deref().unwrap_or_default().to_lowercase();
            wt.name.to_lowercase().contains(&query)
                || path.contains(&query)
                || branch.contains(&query)
        })
        .collect();
    let content_h = worktrees.len() as f32 * WORKTREE_ROW_HEIGHT + 6.0;
    let list_h = content_h.min(WORKTREE_PANEL_MAX_H - TOP_BAR_HEIGHT);

    let filter = theme::input_box(
        t,
        "worktree-foldout-filter",
        &s.worktree_filter,
        "Filter worktrees",
        |s: &mut AppState| &mut s.worktree_filter,
    )
    .autofocus();
    let new = theme::secondary_button(
        t,
        "worktree-foldout-new",
        "New Worktree",
        true,
        |s: &mut AppState, _| {
            s.modal_field_1.clear();
            s.modal_field_2.clear();
            s.dialog = Dialog::CreateWorktree {
                repo_id: None,
                create_new_branch: true,
            };
        },
    );

    let rows = worktrees
        .into_iter()
        .map(|wt| worktree_row(s, t, wt))
        .collect();
    panel(
        t,
        "worktree-foldout",
        width,
        WORKTREE_PANEL_MAX_H,
        TOP_BAR_HEIGHT + list_h,
        true,
    )
    .child(top_bar(t, "worktree-foldout-top", filter, new))
    .child(scroll_list("worktree-foldout-list", list_h, rows).pb(6.0))
}

fn worktree_row(s: &AppState, t: &GitTheme, wt: &WorktreeInfo) -> El {
    let active = match &s.active_worktree_path {
        Some(path) => path == &wt.path,
        None => wt.is_main,
    };
    let stale = wt.missing || wt.is_prunable;
    let open_path = wt.path.clone();
    let open_name = wt.name.clone();
    let menu_path = wt.path.clone();
    let menu_name = wt.name.clone();
    let menu_locked = wt.is_locked;

    let mut title = row().w_full().gap(6.0).center_y().child(
        text(&wt.name)
            .font(if active {
                FONT_UI_SEMIBOLD
            } else {
                FONT_UI_MEDIUM
            })
            .color(t.text)
            .truncate()
            .shrink(),
    );
    if wt.is_main {
        title = title.child(chip(t, "Main", None));
    }
    if let Some(branch) = wt.branch.as_deref() {
        title = title.child(chip(t, branch, Some(&icons::GIT_BRANCH)));
    }
    if wt.is_locked {
        title = title.child(icon(&icons::LOCK, 12.0).color(t.text_muted));
    }

    let mut path = row().w_full().gap(4.0).center_y().child(
        text(wt.path.display().to_string())
            .font(FONT_SM)
            .color(if wt.missing {
                t.warning
            } else {
                t.text_secondary
            })
            .truncate_head()
            .grow(1.0)
            .min_w(0.0),
    );
    if wt.missing {
        path = path.child(icon(&icons::ALERT, 12.0).color(t.warning));
    }

    let mut r = col()
        .key(format!("worktree-row-{}", wt.path.display()))
        .w_full()
        .h(WORKTREE_ROW_HEIGHT)
        .pl(SPACING + 22.0)
        .pr(SPACING)
        .pt(8.0)
        .gap(2.0)
        .fill(if active {
            t.box_selected_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active {
            t.box_selected_bg
        } else {
            t.hover_overlay
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| {
            if stale {
                s.dialog = Dialog::DeleteWorktree {
                    path: open_path.clone(),
                    name: open_name.clone(),
                    force: true,
                };
            } else {
                s.switch_worktree(open_path.clone());
            }
        })
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
            let items = worktree_menu(s, menu_path.clone(), menu_name.clone(), menu_locked);
            s.context_menu = Some(ContextMenuState {
                x: press.x,
                y: press.y,
                items,
            });
        })
        .child(title)
        .child(path);
    if active {
        r = r.child(
            el().absolute(SPACING, 9.0)
                .child(icon(&icons::CHECK, 14.0).color(t.link)),
        );
    } else {
        r = r.child(
            el().absolute(SPACING, 9.0)
                .child(icon(&icons::WORKTREE, 14.0).color(t.text_secondary)),
        );
    }
    r
}

/// A small rounded chip (a worktree's branch, "Main").
fn chip(t: &GitTheme, label: &str, glyph: Option<&'static rune::Icon>) -> El {
    let mut c = row()
        .h(18.0)
        .px(6.0)
        .gap(3.0)
        .center()
        .radius(9.0)
        .fill(t.hover_overlay)
        .border(1.0, t.border_muted);
    if let Some(glyph) = glyph {
        c = c.child(icon(glyph, 10.0).color(t.text_secondary));
    }
    c.child(
        text(label.to_string())
            .font(FONT_SM_SEMIBOLD)
            .color(t.text)
            .max_w(150.0)
            .truncate(),
    )
}

fn worktree_menu(s: &AppState, path: PathBuf, name: String, locked: bool) -> Vec<ContextMenuItem> {
    let editor = s.selected_editor();
    let shell = s.selected_shell();
    vec![
        menu_action(
            &editor
                .map(|e| format!("Open in {}", e.name))
                .unwrap_or_else(|| "Open in editor".to_string()),
            ContextMenuAction::OpenWorktreeInEditor(path.clone()),
            editor.is_some(),
            false,
        ),
        menu_action(
            &shell
                .map(|e| format!("Open in {}", e.name))
                .unwrap_or_else(|| "Open in shell".to_string()),
            ContextMenuAction::OpenWorktreeInShell(path.clone()),
            shell.is_some(),
            false,
        ),
        menu_action(
            "Show in file manager",
            ContextMenuAction::RevealWorktree(path.clone()),
            true,
            false,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Rename worktree…",
            ContextMenuAction::RenameWorktree(path.clone(), name.clone()),
            !locked,
            false,
        ),
        menu_action(
            if locked {
                "Unlock worktree"
            } else {
                "Lock worktree"
            },
            ContextMenuAction::ToggleLockWorktree(path.clone(), !locked),
            true,
            false,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Delete worktree…",
            ContextMenuAction::DeleteWorktree(path, name),
            true,
            true,
        ),
    ]
}

fn branches(s: &AppState, t: &GitTheme) -> El {
    match s.branch_foldout_tab {
        BranchFoldoutTab::Branches => branch_list(s, t),
        BranchFoldoutTab::PullRequests => pull_request_list(s, t),
    }
}

fn branch_panel_w() -> f32 {
    BRANCH_PANEL_W.max(toolbar::BRANCH_BUTTON_W + 1.0)
}

fn branch_list(s: &AppState, t: &GitTheme) -> El {
    let query = s.branch_filter.text.trim().to_lowercase();
    let mut defaults = Vec::new();
    let mut recent = Vec::new();
    let mut other = Vec::new();
    for branch in &s.branches {
        if !query.is_empty()
            && !branch.short_name.to_lowercase().contains(&query)
            && !branch.name.to_lowercase().contains(&query)
        {
            continue;
        }
        if branch.is_default {
            defaults.push(branch);
        } else if branch.kind == BranchKind::Local {
            recent.push(branch);
        } else {
            other.push(branch);
        }
    }
    recent.sort_by_key(|branch| std::cmp::Reverse(branch.tip_timestamp));
    other.sort_by(|a, b| a.name.cmp(&b.name));

    let mut rows = Vec::new();
    let mut content_h = 6.0;
    for (label, branches) in [
        ("Default Branch", defaults),
        ("Recent Branches", recent),
        ("Other Branches", other),
    ] {
        if branches.is_empty() {
            continue;
        }
        rows.push(group_header(t, &format!("branch-group-{label}"), label));
        content_h += GROUP_HEADER_HEIGHT;
        for branch in branches {
            rows.push(branch_row(s, t, branch));
            content_h += BRANCH_ROW_HEIGHT;
        }
    }

    let list_h =
        content_h.min(BRANCH_PANEL_MAX_H - TAB_BAR_HEIGHT - TOP_BAR_HEIGHT - FOOTER_HEIGHT);
    let panel_h = TAB_BAR_HEIGHT + TOP_BAR_HEIGHT + list_h + FOOTER_HEIGHT;

    let filter = theme::input_box(
        t,
        "branch-foldout-filter",
        &s.branch_filter,
        "Filter",
        |s: &mut AppState| &mut s.branch_filter,
    )
    .autofocus();
    let new = theme::secondary_button(
        t,
        "branch-foldout-new",
        "New Branch",
        true,
        |s: &mut AppState, _| {
            s.modal_field_1.clear();
            s.dialog = Dialog::CreateBranch {
                from_commit: None,
                use_default_branch: false,
            };
        },
    );

    panel(
        t,
        "branch-foldout",
        branch_panel_w(),
        BRANCH_PANEL_MAX_H,
        panel_h,
        true,
    )
    .child(tab_bar(s, t))
    .child(top_bar(t, "branch-foldout-filter-bar", filter, new))
    .child(scroll_list("branch-foldout-list", list_h, rows).pb(6.0))
    .child(branch_footer(s, t))
}

fn pull_request_list(s: &AppState, t: &GitTheme) -> El {
    let query = s.branch_filter.text.trim().to_lowercase();
    let pull_requests: Vec<&PullRequest> = s
        .pull_requests
        .iter()
        .filter(|pr| {
            query.is_empty()
                || pr.title.to_lowercase().contains(&query)
                || pr.author_login.to_lowercase().contains(&query)
                || pr.head_ref.to_lowercase().contains(&query)
        })
        .collect();
    let content_h = pull_requests.len() as f32 * PR_ROW_HEIGHT + 6.0;
    let list_h = content_h.min(BRANCH_PANEL_MAX_H - TAB_BAR_HEIGHT - TOP_BAR_HEIGHT);
    let panel_h = TAB_BAR_HEIGHT + TOP_BAR_HEIGHT + list_h;

    let filter = theme::input_box(
        t,
        "pull-request-foldout-filter",
        &s.branch_filter,
        "Filter pull requests",
        |s: &mut AppState| &mut s.branch_filter,
    )
    .autofocus();
    let k = theme::kit(t.dark);
    let refresh = k.elevate(
        row()
            .key("pull-request-foldout-refresh")
            .size(CONTROL_HEIGHT, CONTROL_HEIGHT)
            .center()
            .radius(RADIUS)
            .fill(t.secondary_btn_bg)
            .hover_fill(t.secondary_btn_hover_bg)
            .hover_motion(HOVER_IN, HOVER_OUT)
            .cursor(Cursor::Pointer)
            .press_scale(0.96)
            .on_press(|s: &mut AppState| s.request_refresh())
            .child(icon(&icons::SYNC, 13.0).color(t.text_secondary)),
        &k.elevation.button_neutral,
    );

    let rows = pull_requests
        .into_iter()
        .map(|pr| pull_request_row(s, t, pr))
        .collect();
    panel(
        t,
        "branch-foldout",
        branch_panel_w(),
        BRANCH_PANEL_MAX_H,
        panel_h,
        true,
    )
    .child(tab_bar(s, t))
    .child(top_bar(
        t,
        "pull-request-foldout-filter-bar",
        filter,
        refresh,
    ))
    .child(scroll_list("pull-request-foldout-list", list_h, rows).pb(6.0))
}

fn tab_bar(s: &AppState, t: &GitTheme) -> El {
    let branches = s.branch_foldout_tab == BranchFoldoutTab::Branches;
    row()
        .key("branch-foldout-tabs")
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(tab_item(
            t,
            "branch-tab-branches",
            "Branches",
            None,
            branches,
            BranchFoldoutTab::Branches,
        ))
        .child(theme::v_divider(t))
        .child(tab_item(
            t,
            "branch-tab-pull-requests",
            "Pull Requests",
            Some(s.pull_requests.len()),
            !branches,
            BranchFoldoutTab::PullRequests,
        ))
}

fn tab_item(
    t: &GitTheme,
    key: &str,
    label: &str,
    count: Option<usize>,
    selected: bool,
    target: BranchFoldoutTab,
) -> El {
    let mut inner = row().center().gap(6.0).child(
        text(label.to_string())
            .font(if selected { FONT_UI_SEMIBOLD } else { FONT_UI })
            .color(if selected { t.text } else { t.text_secondary }),
    );
    if let Some(count) = count.filter(|count| *count > 0) {
        inner = inner.child(theme::count_badge(
            t,
            count.to_string(),
            t.tab_count_bg,
            t.text,
        ));
    }
    let bar = el()
        .key(format!("{key}-bar"))
        .w_full()
        .h(if selected { 3.0 } else { 0.0 })
        .fill(t.tab_active_bar)
        .motion(SPRING_POPOVER);

    col()
        .key(key)
        .grow(1.0)
        .h(TAB_BAR_HEIGHT)
        .hover_fill(t.hover_overlay)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| {
            if target == BranchFoldoutTab::PullRequests && s.pull_requests.is_empty() {
                s.request_github_metadata();
            }
            s.branch_foldout_tab = target;
        })
        .child(row().grow(1.0).w_full().center().child(inner))
        .child(bar)
}

fn branch_row(s: &AppState, t: &GitTheme, branch: &Branch) -> El {
    let head = branch.is_head;
    let is_remote = branch.kind == BranchKind::Remote;
    let switch_name = branch.name.clone();
    let menu_name = branch.name.clone();

    let mut r = list_row(
        t,
        format!("branch-row-{}", branch.name),
        BRANCH_ROW_HEIGHT,
        head,
    )
    .on_secondary_press(move |s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
        let items = branch_menu(&menu_name, is_remote, head);
        s.context_menu = Some(ContextMenuState {
            x: press.x,
            y: press.y,
            items,
        });
    })
    .child(
        icon(
            if head {
                &icons::CHECK
            } else {
                &icons::GIT_BRANCH
            },
            16.0,
        )
        .color(if head { t.link } else { t.text_secondary }),
    )
    .child(
        text(&branch.short_name)
            .font(if head { FONT_UI_SEMIBOLD } else { FONT_UI })
            .color(t.text)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );

    if let Some(counts) = branch
        .ahead_behind
        .and_then(|counts| ahead_behind(t, counts))
    {
        r = r.child(counts);
    }
    r = r.child(
        text(format_timestamp(
            branch.tip_timestamp,
            s.store.prefs.prefer_absolute_dates,
        ))
        .font(FONT_SM_NUM)
        .color(t.text_muted),
    );
    if !head {
        r = r.cursor(Cursor::Pointer).on_press(move |s: &mut AppState| {
            s.execute_context_action(ContextMenuAction::SwitchBranch(
                switch_name.clone(),
                is_remote,
            ))
        });
    }
    r
}

fn branch_menu(name: &str, is_remote: bool, is_head: bool) -> Vec<ContextMenuItem> {
    let local = !is_remote;
    vec![
        menu_action(
            "Switch to branch",
            ContextMenuAction::SwitchBranch(name.to_string(), is_remote),
            !is_head,
            false,
        ),
        menu_action(
            "Rename branch…",
            ContextMenuAction::RenameBranch(name.to_string()),
            !is_head && local,
            false,
        ),
        menu_action(
            "Delete branch…",
            ContextMenuAction::DeleteBranch(name.to_string()),
            !is_head && local,
            true,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Merge into current branch…",
            ContextMenuAction::MergeBranchIntoCurrent(name.to_string()),
            !is_head,
            false,
        ),
        menu_action(
            "Rebase current branch onto…",
            ContextMenuAction::RebaseCurrentOnto(name.to_string()),
            !is_head,
            false,
        ),
        ContextMenuItem::Separator,
        menu_action(
            "Create worktree…",
            ContextMenuAction::CreateWorktreeForBranch(name.to_string()),
            true,
            false,
        ),
    ]
}

fn branch_footer(s: &AppState, t: &GitTheme) -> El {
    let current = s.current_branch_name().to_string();
    row()
        .key("branch-foldout-footer")
        .w_full()
        .h(FOOTER_HEIGHT)
        .px(SPACING)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(
            theme::secondary_button(
                t,
                "branch-foldout-merge",
                format!("Choose a branch to merge into {current}"),
                true,
                |s: &mut AppState, _| {
                    s.merge_preview = None;
                    s.dialog = Dialog::MergeOrRebase {
                        mode: MergeDialogMode::Merge,
                        selected_branch: None,
                    };
                },
            )
            .w_full(),
        )
}

fn pull_request_row(s: &AppState, t: &GitTheme, pr: &PullRequest) -> El {
    let number = pr.number;
    let head_ref = pr.head_ref.clone();
    let head_sha = pr.head_sha.clone();
    let head_repo_clone_url = pr.head_repo_clone_url.clone();
    let current = s.status.current_branch.as_deref() == Some(pr.head_ref.as_str());

    let mut title = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(icon(&icons::GIT_PULL_REQUEST, 16.0).color(if pr.draft {
            t.text_muted
        } else {
            t.success
        }))
        .child(
            text(&pr.title)
                .font(FONT_UI_MEDIUM)
                .color(t.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if pr.draft {
        title = title.child(chip(t, "Draft", None));
    }
    if let Some(status) = pr.ci_status {
        title = title.child(icon(t.check_icon(status), 12.0).color(t.check_color(status)));
    }

    col()
        .key(format!("pull-request-row-{}", pr.number))
        .w_full()
        .h(PR_ROW_HEIGHT)
        .px(SPACING)
        .pt(8.0)
        .gap(2.0)
        .fill(if current {
            t.box_selected_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if current {
            t.box_selected_bg
        } else {
            t.hover_overlay
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| {
            s.execute_context_action(ContextMenuAction::CheckoutPullRequest {
                number,
                head_ref: head_ref.clone(),
                head_sha: head_sha.clone(),
                head_repo_clone_url: head_repo_clone_url.clone(),
            })
        })
        .child(title)
        .child(
            text(format!(
                "#{} opened by {} · {}",
                pr.number, pr.author_login, pr.updated_at
            ))
            .font(FONT_SM)
            .color(t.text_secondary)
            .w_full()
            .pl(22.0)
            .truncate(),
        )
}

fn group_header(t: &GitTheme, key: &str, label: &str) -> El {
    row()
        .key(key)
        .w_full()
        .h(GROUP_HEADER_HEIGHT)
        .px(SPACING)
        .pt(4.0)
        .center_y()
        .child(
            text(label.to_string())
                .font(FONT_SM_SEMIBOLD)
                .color(t.text_secondary)
                .w_full()
                .truncate(),
        )
}

/// GitHub Desktop's ahead/behind indicator: tabular counts with their arrows.
fn ahead_behind(t: &GitTheme, counts: AheadBehind) -> Option<El> {
    if counts.ahead == 0 && counts.behind == 0 {
        return None;
    }
    let mut r = row()
        .h(16.0)
        .px(5.0)
        .center_y()
        .gap(5.0)
        .radius(8.0)
        .fill(t.hover_overlay)
        .border(1.0, t.border_muted);
    for (count, arrow) in [
        (counts.behind, &icons::ARROW_DOWN),
        (counts.ahead, &icons::ARROW_UP),
    ] {
        if count > 0 {
            r = r.child(
                row()
                    .gap(2.0)
                    .center_y()
                    .child(text(count.to_string()).font(theme::FONT_XS).color(t.text))
                    .child(icon(arrow, 10.0).color(t.text_secondary)),
            );
        }
    }
    Some(r)
}

fn menu_action(
    label: &str,
    action: ContextMenuAction,
    enabled: bool,
    danger: bool,
) -> ContextMenuItem {
    ContextMenuItem::Action {
        label: label.to_string(),
        shortcut: None,
        danger,
        enabled,
        action,
    }
}
