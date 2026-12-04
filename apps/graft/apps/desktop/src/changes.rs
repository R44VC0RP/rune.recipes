//! Changes sidebar tab (filter, tri-state header, virtualized changed files, stash drawer,
//! GitHub Desktop's commit composer with co-authors, amend and autocomplete, Undo Commit
//! banner) plus the right-pane No Local Changes view with its suggested next actions.

use std::borrow::Cow;

use git_core::{
    AutocompleteItem, CoAuthor, FileChange, FileStatusKind, LineSelection, RepoHost,
    UndoCommitInfo, github, persist,
};
use rune::{
    Color, Cursor, El, GrowthSpec, Icon, Key, KeyEvent, Mods, PointerPress, ScrollSpec, Transition,
    Tx, col, el, icon, row, spacer, text,
};

use crate::icons;
use crate::state::{
    AppState, BgCommand, ContextMenuAction, ContextMenuItem, ContextMenuState, open_external_url,
};
use crate::theme::{
    self, CONTROL_HEIGHT, FILE_ROW_HEIGHT, FONT_SM, FONT_SM_MEDIUM, FONT_SM_SEMIBOLD, FONT_UI,
    FONT_UI_NUM, FONT_UI_SEMIBOLD, FONT_XL, FONT_XS, GitTheme, HOVER_IN, HOVER_OUT, RADIUS,
    RADIUS_SM, SPACING, SPACING_HALF, SPRING_PANEL, SPRING_UNDO,
};

/// GitHub Desktop's 50-character summary guideline.
const SUMMARY_SOFT_LIMIT: usize = 50;
const AVATAR_SIZE: f32 = 26.0;

pub fn sidebar(s: &AppState, t: &GitTheme) -> El {
    let mut root = col()
        .key("changes-sidebar")
        .w_full()
        .fill(t.box_bg)
        .child(changed_files_header(s, t));

    if s.show_changes_filter {
        root = root.child(filter_bar(s, t));
    }

    root = root.child(changed_files_list(s, t));

    if !s.status.stashes.is_empty() {
        root = root.child(stash_bar(s, t));
    }

    let hidden = hidden_included_count(s);
    if hidden > 0 {
        root = root.child(hidden_changes_notice(t, hidden));
    }

    root = root.child(commit_box(s, t));

    if let Some(info) = &s.undo_commit {
        root = root.child(undo_commit_banner(s, info, t));
    }

    root.child(theme::sidebar_divider(t))
}

/// One suggested next action, as GitHub Desktop's blank slate lists them.
struct Suggestion {
    key: &'static str,
    glyph: &'static Icon,
    title: String,
    description: Option<String>,
    menu: &'static str,
    shortcut: Option<&'static str>,
    button: String,
    primary: bool,
    action: Box<dyn Fn(&mut AppState)>,
}

/// GitHub Desktop's No Local Changes view: a light 26px headline, then the suggested actions in
/// one bordered group (the primary one, tinted, in its own group above).
pub fn no_changes_view(s: &AppState, t: &GitTheme) -> El {
    let mut suggestions: Vec<Suggestion> = Vec::new();
    let ahead = s.status.ahead_behind.ahead;
    let branch = s.current_branch_name().to_string();
    let mac = cfg!(target_os = "macos");
    let file_manager = if mac {
        "Finder"
    } else if cfg!(target_os = "windows") {
        "Explorer"
    } else {
        "File Manager"
    };

    if ahead > 0 {
        suggestions.push(Suggestion {
            key: "suggested-push",
            glyph: &icons::CLOUD_UPLOAD,
            title: "Push commits to the origin remote".into(),
            description: Some(format!(
                "You have {ahead} local commit{} waiting to be pushed to GitHub.",
                if ahead == 1 { "" } else { "s" }
            )),
            menu: "Always available in the toolbar for local commits or",
            shortcut: Some(if mac { "⌘P" } else { "Ctrl+P" }),
            button: "Push origin".into(),
            primary: true,
            action: Box::new(|s: &mut AppState| {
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
            }),
        });
    }

    if !s.status.stashes.is_empty() {
        suggestions.push(Suggestion {
            key: "suggested-view-stash",
            glyph: &icons::ARCHIVE,
            title: "View your stashed changes".into(),
            description: Some("Restore them, or discard them once you no longer need them.".into()),
            menu: "Find them at the bottom of the Changes tab",
            shortcut: None,
            button: "View stash".into(),
            primary: ahead == 0,
            action: Box::new(open_stash),
        });
    }

    if let Some(pr) = s.active_pr() {
        let url = pr.html_url.clone();
        suggestions.push(Suggestion {
            key: "suggested-view-pr",
            glyph: &icons::GIT_PULL_REQUEST,
            title: format!("Pull request #{} is open for {branch}", pr.number),
            description: Some(pr.title.clone()),
            menu: "Branch menu",
            shortcut: None,
            button: "View Pull Request".into(),
            primary: false,
            action: Box::new(move |_s: &mut AppState| open_external_url(&url)),
        });
    } else if let Some(url) = create_pull_request_url(s) {
        suggestions.push(Suggestion {
            key: "suggested-create-pr",
            glyph: &icons::GIT_PULL_REQUEST,
            title: "Create a Pull Request from your current branch".into(),
            description: Some(format!(
                "The {branch} branch is ready to be reviewed on GitHub."
            )),
            menu: "Branch menu",
            shortcut: None,
            button: "Create Pull Request".into(),
            primary: false,
            action: Box::new(move |_s: &mut AppState| open_external_url(&url)),
        });
    }

    let editor = s.selected_editor().map(|e| e.name.clone());
    suggestions.push(Suggestion {
        key: "suggested-editor",
        glyph: &icons::CODE,
        title: "Open the repository in your external editor".into(),
        description: Some("Select your editor in Preferences.".into()),
        menu: "Repository menu or",
        shortcut: Some(if mac { "⇧⌘A" } else { "Ctrl+Shift+A" }),
        button: editor
            .map(|name| format!("Open in {name}"))
            .unwrap_or_else(|| "Open in Editor".into()),
        primary: false,
        action: Box::new(|s: &mut AppState| {
            if let (Some(path), Some(editor)) = (s.active_repo_path(), s.selected_editor().cloned())
                && let Err(err) = persist::open_in_editor(&editor, &path)
            {
                s.push_toast(format!("Couldn't open {}: {err}", editor.name), true);
            }
        }),
    });

    suggestions.push(Suggestion {
        key: "suggested-shell",
        glyph: &icons::TERMINAL,
        title: "Open the repository in your terminal".into(),
        description: Some("Pick your shell in Preferences › Integrations.".into()),
        menu: "Repository menu or",
        shortcut: Some("⌃\u{60}"),
        button: "Open in Terminal".into(),
        primary: false,
        action: Box::new(|s: &mut AppState| {
            if let (Some(path), Some(shell)) = (s.active_repo_path(), s.selected_shell().cloned())
                && let Err(err) = persist::open_in_shell(&shell, &path)
            {
                s.push_toast(format!("Couldn't open {}: {err}", shell.name), true);
            }
        }),
    });

    suggestions.push(Suggestion {
        key: "suggested-reveal",
        glyph: &icons::FOLDER,
        title: format!("View the files of your repository in {file_manager}"),
        description: None,
        menu: "Repository menu",
        shortcut: None,
        button: format!("Show in {file_manager}"),
        primary: false,
        action: Box::new(|s: &mut AppState| {
            if let Some(path) = s.active_repo_path()
                && let Err(err) = persist::reveal_in_file_manager(&path)
            {
                s.push_toast(format!("Couldn't reveal the repository: {err}"), true);
            }
        }),
    });

    if s.selected_repo()
        .and_then(|repo| repo.github_owner_repo())
        .is_some()
    {
        suggestions.push(Suggestion {
            key: "suggested-github",
            glyph: &icons::LINK_EXTERNAL,
            title: "Open the repository page on GitHub in your browser".into(),
            description: None,
            menu: "Repository menu or",
            shortcut: Some(if mac { "⇧⌘G" } else { "Ctrl+Shift+G" }),
            button: "View on GitHub".into(),
            primary: false,
            action: Box::new(|s: &mut AppState| {
                s.execute_context_action(ContextMenuAction::ViewRepoOnGitHub)
            }),
        });
    }

    let (primary, rest): (Vec<Suggestion>, Vec<Suggestion>) =
        suggestions.into_iter().partition(|item| item.primary);

    let header = row()
        .key("no-changes-header")
        .w_full()
        .gap(20.0)
        .items_end()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(text("No local changes").font(FONT_XL).color(t.text))
                .child(
                    text(format!(
                        "There are no uncommitted changes in this repository. Here are some \
                         friendly suggestions for what to do next with {branch}."
                    ))
                    .font(FONT_UI)
                    .color(t.text_secondary)
                    .wrap(),
                ),
        )
        .child(
            row()
                .size(64.0, 64.0)
                .center()
                .radius(16.0)
                .fill(t.box_alt_bg)
                .border(1.0, t.border_muted)
                .child(icon(&icons::GIT_COMMIT, 30.0).color(t.text_muted)),
        );

    let mut content = col()
        .key("suggested-next-actions")
        .w_full()
        .max_w(600.0)
        .gap(SPACING)
        .child(header.mb(SPACING));
    if !primary.is_empty() {
        content = content.child(suggestion_group(t, "suggested-primary", primary));
    }
    if !rest.is_empty() {
        content = content.child(suggestion_group(t, "suggested-others", rest));
    }

    col()
        .key("no-local-changes")
        .w_full()
        .h_full()
        .fill(t.bg)
        .padding(40.0)
        .items_center()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
}

fn suggestion_group(t: &GitTheme, key: &str, items: Vec<Suggestion>) -> El {
    let count = items.len();
    // An outer 1px ring rather than a border: the rows' own fills would paint over a border.
    let mut group = col()
        .key(key)
        .w_full()
        .radius(RADIUS)
        .fill(t.bg)
        .box_shadow(rune::Shadow {
            spread: 1.0,
            color: t.border,
            ..Default::default()
        });
    for (index, item) in items.into_iter().enumerate() {
        group = group.child(suggestion_row(t, item, index + 1 < count));
    }
    group
}

fn suggestion_row(t: &GitTheme, item: Suggestion, divider: bool) -> El {
    let mut text_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(text(item.title).font(FONT_UI_SEMIBOLD).color(t.text).wrap());
    if let Some(description) = item.description {
        text_col = text_col.child(text(description).font(FONT_UI).color(t.text).wrap());
    }
    let mut discover = row()
        .gap(5.0)
        .center_y()
        .child(text(item.menu).font(FONT_UI).color(t.text_secondary));
    if let Some(keys) = item.shortcut {
        discover = discover.child(theme::kbd(t, keys));
    }
    text_col = text_col.child(discover.mt(2.0));

    let action = item.action;
    let button = if item.primary {
        theme::primary_button(
            t,
            format!("{}-button", item.key),
            item.button,
            true,
            move |s: &mut AppState, _tx: &mut Tx| action(s),
        )
    } else {
        theme::secondary_button(
            t,
            format!("{}-button", item.key),
            item.button,
            true,
            move |s: &mut AppState, _tx: &mut Tx| action(s),
        )
    };

    let mut row_el = row()
        .key(item.key)
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(20.0)
        .center_y()
        .radius(if item.primary { RADIUS } else { 0.0 })
        .fill(if item.primary {
            t.suggested_bg
        } else {
            Color::TRANSPARENT
        })
        .child(
            row()
                .size(24.0, 24.0)
                .center()
                .child(icon(item.glyph, 22.0).color(if item.primary {
                    t.link
                } else {
                    t.text_secondary
                })),
        )
        .child(text_col)
        .child(button.min_w(120.0));
    if divider {
        row_el = row_el.border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    }
    row_el
}

fn changed_files_header(s: &AppState, t: &GitTheme) -> El {
    let total = s.status.files.len();
    let indices = filtered_file_indices(s);
    let files: Vec<&FileChange> = indices.iter().map(|&i| &s.status.files[i]).collect();
    let visible = files.len();
    let all_selected = visible > 0 && files.iter().all(|file| file.selection.is_all());
    let mixed = !all_selected && files.iter().any(|file| !file.selection.is_none());
    let label = if visible < total {
        format!("{visible} of {total} changed files")
    } else {
        format!("{total} changed file{}", if total == 1 { "" } else { "s" })
    };

    row()
        .key("changed-files-header")
        .w_full()
        .h(FILE_ROW_HEIGHT + 1.0)
        .pl(SPACING)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .fill(t.box_alt_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .on_secondary_press(|s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
            let items = header_menu(s);
            s.context_menu = Some(ContextMenuState {
                x: press.x,
                y: press.y,
                items,
            });
        })
        .child(theme::checkbox(
            t,
            "changes-select-all",
            all_selected,
            mixed,
            |s: &mut AppState, _tx: &mut Tx| include_filtered_files(s),
        ))
        .child(
            text(label)
                .font(FONT_UI_NUM)
                .color(t.text_secondary)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(theme::icon_button(
            t,
            "changes-filter-toggle",
            &icons::FILTER,
            22.0,
            s.show_changes_filter,
            |s: &mut AppState| {
                s.show_changes_filter = !s.show_changes_filter;
                if !s.show_changes_filter {
                    s.changes_filter.clear();
                }
            },
        ))
}

fn filter_bar(s: &AppState, t: &GitTheme) -> El {
    let clear = (!s.changes_filter.text.is_empty()).then(|| {
        row()
            .key("changes-filter-clear")
            .size(18.0, 18.0)
            .center()
            .radius(9.0)
            .cursor(Cursor::Pointer)
            .hover_fill(t.hover_overlay)
            .hover_motion(HOVER_IN, HOVER_OUT)
            .on_press(|s: &mut AppState| s.changes_filter.clear())
            .child(icon(&icons::X, 11.0).color(t.text_muted))
    });

    row()
        .key("changes-filter-bar")
        .w_full()
        .px(SPACING)
        .py(6.0)
        .center_y()
        .fill(t.box_alt_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .transition(Transition::offset(0.0, -4.0).combined(Transition::opacity()))
        .transition_motion(SPRING_PANEL, SPRING_PANEL)
        .child(theme::input_with_trailing(
            t,
            "changes-filter-input",
            &s.changes_filter,
            "Filter changed files",
            |s: &mut AppState| &mut s.changes_filter,
            clear,
            None::<fn(&mut AppState)>,
        ))
}

fn changed_files_list(s: &AppState, t: &GitTheme) -> El {
    let indices = filtered_file_indices(s);
    let key_indices = indices.clone();
    let row_indices = indices;
    let theme = *t;

    col()
        .key("changed-files-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key("changed-files-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    row_indices.len(),
                    FILE_ROW_HEIGHT,
                    move |s: &AppState, i: usize| {
                        Cow::Borrowed(s.status.files[key_indices[i]].path.as_str())
                    },
                    move |s: &AppState, i: usize| change_row(s, &theme, row_indices[i]),
                ),
        )
}

fn filtered_file_indices(s: &AppState) -> Vec<usize> {
    let query = s.changes_filter.text.trim().to_lowercase();
    s.status
        .files
        .iter()
        .enumerate()
        .filter(|(_, file)| query.is_empty() || file.path.to_lowercase().contains(&query))
        .map(|(index, _)| index)
        .collect()
}

/// The header checkbox selects the rows the filter shows; the rest keep their inclusion.
fn include_filtered_files(s: &mut AppState) {
    let indices = filtered_file_indices(s);
    let include = indices
        .iter()
        .any(|&i| !s.status.files[i].selection.is_all());
    for &i in &indices {
        s.status.files[i].selection = if include {
            LineSelection::All
        } else {
            LineSelection::None
        };
    }
}

/// Included files the active filter hides: they are still committed.
fn hidden_included_count(s: &AppState) -> usize {
    let indices = filtered_file_indices(s);
    s.status
        .files
        .iter()
        .enumerate()
        .filter(|(index, file)| !file.selection.is_none() && !indices.contains(index))
        .count()
}

/// A file row's include checkbox; on the accent-filled active row it turns to a white outline
/// so it never disappears into the selection.
fn row_checkbox(
    t: &GitTheme,
    key: String,
    checked: bool,
    mixed: bool,
    on_accent: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    if !on_accent {
        return theme::checkbox(t, key, checked, mixed, on_press);
    }
    let ink = t.text_on_accent;
    let mut mark = el()
        .key(key)
        .size(14.0, 14.0)
        .radius(RADIUS_SM)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if checked || mixed {
            ink.alpha(0.18)
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, ink.alpha(0.85))
        .press_scale(0.94)
        .on_press_tx(on_press);
    if mixed {
        mark = mark.child(el().w(8.0).h(2.0).radius(1.0).fill(ink));
    } else if checked {
        mark = mark.child(icon(&icons::CHECK, 10.0).color(ink));
    }
    mark
}

fn change_row(s: &AppState, t: &GitTheme, index: usize) -> El {
    let Some(file) = s.status.files.get(index) else {
        return row().h(FILE_ROW_HEIGHT);
    };

    let select_path = file.path.clone();
    let menu_path = file.path.clone();
    let check_path = file.path.clone();
    let active = !s.viewing_stash && s.active_change_path.as_deref() == Some(file.path.as_str());
    let selected = !s.viewing_stash && s.selected_change_paths.contains(file.path.as_str());
    let checked = file.selection.is_all();
    let mixed = !checked && !file.selection.is_none();

    let text_color = if active { t.text_on_accent } else { t.text };
    let dir_color = if active {
        t.text_on_accent.alpha(0.72)
    } else {
        t.text_secondary
    };

    let label = theme::path_text(&file.path, dir_color, text_color, 530.0).grow(1.0);

    let mut row_el = row()
        .key(format!("change-row-{index}"))
        .w_full()
        .h(FILE_ROW_HEIGHT)
        .pl(SPACING)
        .pr(SPACING)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            let mods = tx.mods();
            press_change_row(s, select_path.clone(), mods);
        })
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
            s.select_change_file(menu_path.clone());
            let items = file_menu(s, &menu_path);
            s.context_menu = Some(ContextMenuState {
                x: press.x,
                y: press.y,
                items,
            });
        });

    if active {
        row_el = row_el.fill(t.box_selected_active_bg);
    } else if selected {
        row_el = row_el
            .fill(t.box_selected_bg)
            .hover_fill(t.box_selected_bg)
            .hover_motion(HOVER_IN, HOVER_OUT);
    } else {
        row_el = row_el
            .hover_fill(t.box_hover_bg)
            .hover_motion(HOVER_IN, HOVER_OUT);
    }

    let status_color = if active {
        t.text_on_accent
    } else {
        t.status_color(file.status)
    };
    row_el
        .child(row_checkbox(
            t,
            format!("change-check-{index}"),
            checked,
            mixed,
            active,
            move |s: &mut AppState, _tx: &mut Tx| toggle_file_selection(s, &check_path),
        ))
        .child(label)
        .child(icon(t.status_icon(file.status), 16.0).color(status_color))
}

/// A changed-file press: Shift extends the selection from the active file through the filtered
/// rows, Cmd toggles one path (never emptying the selection), a plain press selects it alone.
fn press_change_row(s: &mut AppState, path: String, mods: Mods) {
    s.viewing_stash = false;
    if mods.shift
        && let Some(clicked) = s.status.files.iter().position(|file| file.path == path)
    {
        let anchor = s
            .active_change_path
            .as_deref()
            .and_then(|active| s.status.files.iter().position(|file| file.path == active))
            .unwrap_or(clicked);
        let (lo, hi) = if anchor <= clicked {
            (anchor, clicked)
        } else {
            (clicked, anchor)
        };
        s.selected_change_paths = filtered_file_indices(s)
            .into_iter()
            .filter(|index| (lo..=hi).contains(index))
            .map(|index| s.status.files[index].path.clone())
            .collect();
        s.active_change_path = Some(path);
    } else if mods.cmd || mods.ctrl {
        if s.selected_change_paths.contains(&path) {
            if s.selected_change_paths.len() > 1 {
                s.selected_change_paths.remove(&path);
            }
        } else {
            s.selected_change_paths.insert(path.clone());
        }
        s.active_change_path = Some(path);
    } else {
        s.select_change_file(path);
        return;
    }
    // One file left shows its diff; several show the multi-file summary.
    if s.selected_change_paths.len() == 1
        && let Some(only) = s.selected_change_paths.first().cloned()
    {
        s.select_change_file(only);
    }
}

fn toggle_file_selection(s: &mut AppState, path: &str) {
    if let Some(file) = s.status.files.iter_mut().find(|f| f.path == path) {
        file.selection = if file.selection.is_all() {
            LineSelection::None
        } else {
            LineSelection::All
        };
    }
}

fn stash_bar(s: &AppState, t: &GitTheme) -> El {
    let open = s.viewing_stash;
    row()
        .key("stashed-changes-bar")
        .w_full()
        .h(FILE_ROW_HEIGHT + 4.0)
        .px(SPACING)
        .gap(8.0)
        .center_y()
        .fill(if open {
            t.box_selected_bg
        } else {
            t.box_alt_bg
        })
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .cursor(Cursor::Pointer)
        .hover_fill(if open {
            t.box_selected_bg
        } else {
            t.box_hover_bg
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .on_press(toggle_stash)
        .child(icon(&icons::ARCHIVE, 16.0).color(t.text_secondary))
        .child(
            text("Stashed Changes")
                .font(FONT_UI_SEMIBOLD)
                .color(t.text)
                .truncate(),
        )
        .child(theme::count_badge(
            t,
            s.status.stashes.len().to_string(),
            if open { t.raised_bg } else { t.badge_bg },
            t.badge_text,
        ))
        .child(spacer())
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
            )
            .color(t.text_secondary),
        )
}

/// Compact ghost toggle for the description's action bar (Co-Authors, Amend).
fn bar_toggle(
    t: &GitTheme,
    key: &str,
    glyph: &'static Icon,
    label: &str,
    on: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let ink = if on { t.link } else { t.text_secondary };
    row()
        .key(key)
        .h(22.0)
        .px(6.0)
        .gap(5.0)
        .center_y()
        .radius(RADIUS_SM)
        .fill(if on {
            t.accent.alpha(0.14)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if on {
            t.accent.alpha(0.2)
        } else {
            t.hover_overlay
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .press_scale(0.97)
        .on_press(on_press)
        .child(icon(glyph, 14.0).color(ink))
        .child(text(label.to_string()).font(FONT_SM_MEDIUM).color(ink))
}

/// Commit from the composer once it is ready (Enter in the Summary, Cmd/Ctrl+Enter anywhere).
fn submit_commit(s: &mut AppState) {
    if s.can_commit() {
        s.trigger_commit();
    }
}

/// Flip Amend, first filling an empty composer from the commit it will amend.
fn toggle_amend(s: &mut AppState) {
    s.amend_mode = !s.amend_mode;
    if s.amend_mode
        && s.commit_summary.text.trim().is_empty()
        && let Some(last) = s.commits.first().cloned()
    {
        s.commit_summary.replace_text(last.summary);
        s.commit_description.replace_text(last.body);
    }
}

/// Amber bar above the composer: files included for the commit but hidden by the filter.
fn hidden_changes_notice(t: &GitTheme, hidden: usize) -> El {
    let label = format!("Hidden changes will be committed ({hidden} hidden)");
    row()
        .key("hidden-changes-notice")
        .w_full()
        .h(24.0)
        .px(SPACING)
        .gap(6.0)
        .center_y()
        .fill(t.warning_bg)
        .child(icon(&icons::ALERT, 12.0).color(t.warning))
        .child(text(label).font(FONT_SM_SEMIBOLD).color(t.text).truncate())
}

fn commit_box(s: &AppState, t: &GitTheme) -> El {
    let mut composer = col()
        .key("commit-message")
        .w_full()
        .padding(SPACING)
        .gap(8.0)
        .fill(t.box_alt_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);

    let matches = autocomplete_matches(s);
    if !matches.is_empty() {
        let mut suggestions = col()
            .key("commit-autocomplete")
            .w_full()
            .padding(4.0)
            .radius(RADIUS)
            .fill(t.raised_bg)
            .clip_rounded(RADIUS);
        for entry in matches {
            let insert = entry.insert_text.clone();
            let mut suggestion = row()
                .w_full()
                .h(24.0)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .cursor(Cursor::Pointer)
                .hover_fill(t.hover_overlay)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .on_press(move |s: &mut AppState| insert_autocomplete(s, &insert))
                .child(
                    text(entry.label.as_str())
                        .font(FONT_UI)
                        .color(t.text)
                        .truncate(),
                );
            if !entry.subtitle.is_empty() {
                suggestion = suggestion.child(spacer()).child(
                    text(entry.subtitle.as_str())
                        .font(FONT_SM)
                        .color(t.text_muted)
                        .truncate(),
                );
            }
            suggestions = suggestions.child(suggestion);
        }
        composer = composer.child(theme::floating(t, suggestions));
    }

    if s.amend_mode {
        composer = composer.child(
            row()
                .key("amend-notice")
                .w_full()
                .h(24.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(t.warning_bg)
                .border(1.0, t.warning_border)
                .child(icon(&icons::ALERT, 12.0).color(t.warning))
                .child(
                    text("Amending the last commit")
                        .font(FONT_SM_SEMIBOLD)
                        .color(t.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text("Cancel")
                        .font(FONT_SM_SEMIBOLD)
                        .color(t.link)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut AppState| {
                            s.amend_mode = false;
                            s.commit_summary.clear();
                            s.commit_description.clear();
                        }),
                ),
        );
    }

    let user = if !s.repo_user_name_cache.trim().is_empty() {
        s.repo_user_name_cache.clone()
    } else if !s.store.prefs.git_user_name.trim().is_empty() {
        s.store.prefs.git_user_name.clone()
    } else {
        s.active_account()
            .map(|a| a.name.clone())
            .unwrap_or_default()
    };

    let summary_len = s.commit_summary.text.chars().count();
    let counter = (summary_len > SUMMARY_SOFT_LIMIT).then(|| {
        row()
            .key("commit-summary-length")
            .h(16.0)
            .px(5.0)
            .gap(3.0)
            .center()
            .radius(8.0)
            .fill(t.warning_bg)
            .child(icon(&icons::ALERT, 10.0).color(t.warning))
            .child(text(summary_len.to_string()).font(FONT_XS).color(t.warning))
    });
    composer = composer.child(
        row()
            .key("commit-summary-row")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(theme::avatar_badge(&user, AVATAR_SIZE))
            .child(
                theme::input_with_trailing(
                    t,
                    "commit-summary",
                    &s.commit_summary,
                    "Summary (required)",
                    |s: &mut AppState| &mut s.commit_summary,
                    counter,
                    Some(submit_commit),
                )
                .grow(1.0)
                .min_w(0.0),
            ),
    );

    let co_count = s.co_authors.len();
    let co_label = if co_count > 0 {
        format!("Co-Authors ({co_count})")
    } else {
        "Co-Authors".to_string()
    };
    let action_bar = row()
        .w_full()
        .gap(2.0)
        .center_y()
        .child(bar_toggle(
            t,
            "co-authors-toggle",
            &icons::PEOPLE,
            &co_label,
            s.show_co_authors,
            |s: &mut AppState| s.show_co_authors = !s.show_co_authors,
        ))
        .child(el().w(1.0).h(14.0).mx(2.0).fill(t.border))
        .child(bar_toggle(
            t,
            "amend-toggle",
            &icons::HISTORY,
            "Amend",
            s.amend_mode,
            toggle_amend,
        ));
    composer = composer.child(
        theme::textarea_with_footer(
            t,
            "commit-description",
            &s.commit_description,
            "Description",
            64.0,
            |s: &mut AppState| &mut s.commit_description,
            Some(action_bar),
        )
        // Cmd/Ctrl+Enter in the description commits instead of breaking the line.
        .on_key_preview(|s: &mut AppState, key: &KeyEvent, _tx: &mut Tx| {
            if key.key == Key::Enter && key.mods.cmd {
                submit_commit(s);
                return true;
            }
            false
        }),
    );

    if s.show_co_authors {
        let mut panel = col()
            .key("co-authors-panel")
            .w_full()
            .gap(6.0)
            .transition(Transition::offset(0.0, -4.0).combined(Transition::opacity()))
            .transition_motion(SPRING_PANEL, SPRING_PANEL);
        if !s.co_authors.is_empty() {
            let mut chips = row().w_full().gap(4.0).flex_wrap();
            for co_author in &s.co_authors {
                chips = chips.child(co_author_chip(t, co_author));
            }
            panel = panel.child(chips);
        }
        let can_add = !s.co_authors_input.text.trim().is_empty();
        let mut add = row()
            .key("co-author-add")
            .size(CONTROL_HEIGHT, CONTROL_HEIGHT)
            .center()
            .radius(RADIUS)
            .fill(t.secondary_btn_bg)
            .border(1.0, t.border);
        if can_add {
            add = add
                .cursor(Cursor::Pointer)
                .hover_fill(t.secondary_btn_hover_bg)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .on_press(add_co_author);
        } else {
            add = add.opacity(0.5);
        }
        panel = panel.child(
            row()
                .key("co-author-row")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    theme::input_box(
                        t,
                        "co-author-input",
                        &s.co_authors_input,
                        "@username",
                        |s: &mut AppState| &mut s.co_authors_input,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(add.child(icon(&icons::PLUS, 12.0).color(t.text))),
        );
        composer = composer.child(panel);
    }

    let total = s.status.files.len();
    let selected = s.selected_file_count();
    let label = if s.amend_mode {
        "Amend last commit".to_string()
    } else if selected > 0 && selected < total {
        format!(
            "Commit {selected} of {total} files to {}",
            s.current_branch_name()
        )
    } else {
        format!("Commit to {}", s.current_branch_name())
    };

    composer.child(
        theme::primary_button(
            t,
            "commit-button",
            label,
            s.can_commit(),
            |s: &mut AppState, _tx: &mut Tx| {
                s.trigger_commit();
            },
        )
        .w_full()
        .h(30.0)
        .mt(2.0),
    )
}

fn co_author_chip(t: &GitTheme, co_author: &CoAuthor) -> El {
    let label = co_author
        .username
        .as_deref()
        .map(|username| format!("@{username}"))
        .unwrap_or_else(|| co_author.name.clone());
    let name = co_author.name.clone();
    let email = co_author.email.clone();

    row()
        .key(format!("co-author-{}", co_author.email))
        .h(20.0)
        .pl(6.0)
        .pr(2.0)
        .gap(3.0)
        .center_y()
        .radius(10.0)
        .fill(t.co_author_bg)
        .border(1.0, t.co_author_border)
        .child(text(label).font(FONT_SM_MEDIUM).color(t.text).truncate())
        .child(
            row()
                .size(16.0, 16.0)
                .center()
                .radius(8.0)
                .cursor(Cursor::Pointer)
                .hover_fill(t.hover_overlay)
                .on_press(move |s: &mut AppState| {
                    s.co_authors
                        .retain(|c| !(c.name == name && c.email == email));
                })
                .child(icon(&icons::X, 9.0).color(t.text_secondary)),
        )
}

fn undo_commit_banner(s: &AppState, info: &UndoCommitInfo, t: &GitTheme) -> El {
    row()
        .key("undo-commit-banner")
        .w_full()
        .padding(SPACING)
        .gap(SPACING)
        .center_y()
        .fill(t.box_alt_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .transition(Transition::offset(0.0, 12.0).combined(Transition::opacity()))
        .transition_motion(SPRING_UNDO, SPRING_UNDO)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text("Committed just now")
                        .font(FONT_UI_SEMIBOLD)
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    row()
                        .gap(SPACING_HALF)
                        .center_y()
                        .child(
                            text(info.short_sha.as_str())
                                .font(theme::FONT_MONO_SM)
                                .color(t.text_muted),
                        )
                        .child(
                            text(info.summary.as_str())
                                .font(FONT_SM)
                                .color(t.text_secondary)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                ),
        )
        .child(theme::secondary_button(
            t,
            "undo-commit",
            "Undo",
            !s.undo_in_flight && s.progress.is_none(),
            |s: &mut AppState, _tx: &mut Tx| {
                s.execute_context_action(ContextMenuAction::UndoCommit);
            },
        ))
}

fn header_menu(s: &AppState) -> Vec<ContextMenuItem> {
    let any = !s.status.files.is_empty();
    vec![
        menu_item(
            "Stash All Changes",
            false,
            any,
            ContextMenuAction::StashAllChanges,
        ),
        menu_item(
            "Discard All Changes…",
            true,
            any,
            ContextMenuAction::DiscardAllChanges,
        ),
        ContextMenuItem::Separator,
        menu_item(
            "Include All Files",
            false,
            any,
            ContextMenuAction::IncludeAllFiles,
        ),
        menu_item(
            "Exclude All Files",
            false,
            any,
            ContextMenuAction::ExcludeAllFiles,
        ),
    ]
}

fn file_menu(s: &AppState, path: &str) -> Vec<ContextMenuItem> {
    let status = s
        .status
        .files
        .iter()
        .find(|f| f.path == path)
        .map(|f| f.status);
    let mut items = vec![
        menu_item(
            "Open in External Editor",
            false,
            true,
            ContextMenuAction::OpenFileInEditor(path.to_string()),
        ),
        menu_item(
            "Reveal in Finder",
            false,
            true,
            ContextMenuAction::RevealFile(path.to_string()),
        ),
        ContextMenuItem::Separator,
        menu_item(
            "Copy File Path",
            false,
            true,
            ContextMenuAction::CopyFilePath(path.to_string()),
        ),
        menu_item(
            "Copy Relative File Path",
            false,
            true,
            ContextMenuAction::CopyRelativePath(path.to_string()),
        ),
    ];
    if matches!(status, Some(FileStatusKind::Untracked)) {
        items.push(ContextMenuItem::Separator);
        items.push(menu_item(
            "Ignore File",
            false,
            true,
            ContextMenuAction::IgnoreFile(path.to_string()),
        ));
        if let Some(extension) = file_extension(path) {
            items.push(menu_item(
                "Ignore Extension",
                false,
                true,
                ContextMenuAction::IgnoreExtension(extension),
            ));
        }
    }
    items.push(ContextMenuItem::Separator);
    items.push(menu_item(
        "Discard Changes…",
        true,
        true,
        ContextMenuAction::DiscardFile(path.to_string()),
    ));
    items
}

fn menu_item(
    label: &str,
    danger: bool,
    enabled: bool,
    action: ContextMenuAction,
) -> ContextMenuItem {
    ContextMenuItem::Action {
        label: label.to_string(),
        shortcut: None,
        danger,
        enabled,
        action,
    }
}

fn file_extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        return None;
    }
    Some(extension.to_string())
}

fn autocomplete_matches(s: &AppState) -> Vec<&AutocompleteItem> {
    let token = s
        .commit_summary
        .text
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or("");
    let wants_issue = match token.chars().next() {
        Some('#') => true,
        Some('@') => false,
        _ => return Vec::new(),
    };
    let prefix = token.to_lowercase();
    s.autocomplete_items
        .iter()
        .filter(|item| item.is_issue == wants_issue && item.key.to_lowercase().starts_with(&prefix))
        .take(6)
        .collect()
}

fn insert_autocomplete(s: &mut AppState, insert: &str) {
    let text = s.commit_summary.text.clone();
    let cut = text
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let mut next = String::with_capacity(text.len() + insert.len() + 1);
    next.push_str(&text[..cut]);
    next.push_str(insert);
    next.push(' ');
    s.commit_summary.replace_text(next);
}

fn add_co_author(s: &mut AppState) {
    let username = s
        .co_authors_input
        .text
        .trim()
        .trim_start_matches('@')
        .trim()
        .to_string();
    if username.is_empty() {
        return;
    }
    if !s
        .co_authors
        .iter()
        .any(|c| c.username.as_deref() == Some(username.as_str()))
    {
        // Collaborators carry no public email, so the trailer uses GitHub's noreply address.
        s.co_authors.push(CoAuthor {
            name: username.clone(),
            email: format!("{username}@users.noreply.github.com"),
            username: Some(username),
        });
    }
    s.co_authors_input.clear();
}

fn open_stash(s: &mut AppState) {
    s.viewing_stash = true;
    let Some(stash) = s.status.stashes.first().cloned() else {
        return;
    };
    let Some(file) = stash.files.first().cloned() else {
        return;
    };
    s.active_stash_file = Some(file.path.clone());
    if let Some(repo_path) = s.active_repo_path() {
        s.send_bg(BgCommand::LoadStashFileDiff {
            repo_path,
            stash_ref: stash.ref_name,
            file,
            hide_whitespace: s.store.prefs.hide_whitespace_changes,
        });
    }
}

fn toggle_stash(s: &mut AppState) {
    if !s.viewing_stash {
        open_stash(s);
        return;
    }
    s.viewing_stash = false;
    s.active_stash_file = None;
    if let Some(path) = s.active_change_path.clone() {
        s.select_change_file(path);
    }
}

fn create_pull_request_url(s: &AppState) -> Option<String> {
    let repo = s.selected_repo()?;
    let (owner, name) = repo.github_owner_repo()?;
    let enterprise_host = match &repo.host {
        RepoHost::GitHub {
            enterprise_host, ..
        } => enterprise_host.as_deref(),
        RepoHost::Other => None,
    };
    Some(github::web_compare_url(
        owner,
        name,
        s.current_branch_name(),
        Some(repo.default_branch.as_str()),
        enterprise_host,
    ))
}
