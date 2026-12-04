//! History sidebar tab (filter + full-history search, Compare-to-branch Behind/Ahead,
//! virtualized 50px commits, drag-to-squash / reorder / cherry-pick with an insertion overlay)
//! and the right pane: GitHub Desktop's commit summary header, the resizable commit file list
//! and its diff.

use std::borrow::Cow;
use std::rc::Rc;

use git_core::history::format_timestamp;
use git_core::{Commit, CommitDetails, FileChange, ResetMode};
use rune::{
    Color, Cursor, Drag, El, GrowthSpec, Phase, PointerPress, ScrollSpec, Tx, col, el, icon, row,
    text,
};

use crate::diff_view;
use crate::icons;
use crate::state::{
    AppState, BgCommand, CompareTab, ContextMenuAction, ContextMenuItem, ContextMenuState, Dialog,
    DragState, MergeDialogMode, copy_to_clipboard,
};
use crate::theme::{
    self, COMMIT_FILES_MAX_W, COMMIT_FILES_MIN_W, COMMIT_ROW_HEIGHT, CONTROL_HEIGHT,
    FILE_ROW_HEIGHT, FONT_MD, FONT_MONO_SM, FONT_SM, FONT_SM_MEDIUM, FONT_SM_NUM, FONT_UI,
    FONT_UI_MEDIUM, FONT_UI_SEMIBOLD, FONT_XS, GitTheme, HOVER_IN, HOVER_OUT, RADIUS, RADIUS_SM,
    SPACING, SPRING_TAB, TAB_BAR_HEIGHT, avatar_badge, secondary_button, top_chrome_height,
};

/// Widest a tag pill gets before its name truncates.
const TAG_PILL_MAX_W: f32 = 104.0;

pub fn sidebar(s: &AppState, t: &GitTheme) -> El {
    let mut root = col()
        .key("history-sidebar")
        .w_full()
        .h_full()
        .fill(t.box_bg);
    root = root.child(filter_bar(s, t));
    if s.compare_mode {
        root = root.child(compare_bar(s, t));
    }

    let scope = if s.compare_mode {
        match s.compare_tab {
            CompareTab::Behind => "behind",
            CompareTab::Ahead => "ahead",
        }
    } else {
        "commit"
    };
    let rows: Rc<Vec<Commit>> = if s.compare_mode {
        let list: &[Commit] = match (s.compare_data.as_ref(), s.compare_tab) {
            (Some(data), CompareTab::Behind) => &data.behind,
            (Some(data), CompareTab::Ahead) => &data.ahead,
            (None, _) => &[],
        };
        Rc::new(list.to_vec())
    } else if s.history_search_active.is_some() {
        // A search reaches past the loaded branch log (authors, regexes, full SHAs), so its
        // results are shown as Git returned them instead of being filtered again here.
        Rc::new(s.commits.clone())
    } else {
        let query = s.history_filter.text.trim().to_lowercase();
        Rc::new(
            s.commits
                .iter()
                .filter(|commit| commit_matches(commit, &query))
                .cloned()
                .collect(),
        )
    };

    let count = rows.len();
    let keys = rows.clone();
    let build_rows = rows.clone();
    let reorderable = !s.compare_mode;
    let theme = *t;
    let list = col()
        .key("history-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            COMMIT_ROW_HEIGHT,
            move |_s: &AppState, i: usize| Cow::Owned(format!("history-{scope}-{}", keys[i].sha)),
            move |s: &AppState, i: usize| commit_row(s, &theme, &build_rows, i, reorderable),
        );

    root = root.child(
        col()
            .key("history-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
    );

    if !s.compare_mode && s.commits.len() >= 100 {
        root = root.child(load_older_button(s, t));
    }
    if s.compare_mode
        && s.compare_tab == CompareTab::Behind
        && let Some(data) = s.compare_data.as_ref()
        && !data.behind.is_empty()
    {
        root = root.child(merge_into_bar(s, t, &data.base_branch));
    }
    root.child(theme::sidebar_divider(t))
}

pub fn detail_pane(s: &AppState, t: &GitTheme) -> El {
    let Some(details) = s.commit_details.as_ref() else {
        return empty_detail(t);
    };
    if details.commits.is_empty() {
        return empty_detail(t);
    }

    let header = if details.commits.len() > 1 {
        multi_commit_header(s, t, details)
    } else {
        commit_header(s, t, details)
    };
    let active_file = s
        .active_commit_file
        .as_ref()
        .and_then(|path| details.files.iter().find(|file| &file.path == path));

    col()
        .key("history-detail")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(header)
        .child(
            row()
                .key("history-detail-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(commit_files(s, t, details))
                .child(
                    diff_view::render_file_diff(
                        s,
                        t,
                        active_file,
                        s.commit_file_diff.as_ref(),
                        false,
                    )
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full(),
                )
                // Drawn last so it straddles the list's hairline above both panes.
                .child(resize_grip(t, s.commit_files_width)),
        )
}

fn empty_detail(t: &GitTheme) -> El {
    col()
        .key("history-detail-empty")
        .w_full()
        .h_full()
        .center()
        .gap(8.0)
        .fill(t.bg)
        .child(icon(&icons::GIT_COMMIT, 28.0).color(t.text_muted))
        .child(
            text("No commit selected")
                .font(FONT_UI)
                .color(t.text_secondary),
        )
}

fn filter_bar(s: &AppState, t: &GitTheme) -> El {
    let active = s.compare_mode;
    row()
        .key("history-filter-bar")
        .w_full()
        .padding(SPACING)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            theme::submit_input(
                t,
                "history-filter",
                &s.history_filter,
                "Filter",
                |s: &mut AppState| &mut s.history_filter,
                |s: &mut AppState| {
                    // Return searches the whole history, past the commits loaded so far;
                    // an empty filter brings the branch log back.
                    let query = s.history_filter.text.trim().to_string();
                    s.history_search_active = if query.is_empty() {
                        None
                    } else {
                        Some(query.clone())
                    };
                    if query.is_empty() {
                        s.request_refresh();
                    } else if let Some(repo_path) = s.active_repo_path() {
                        s.send_bg(BgCommand::SearchCommits { repo_path, query });
                    }
                },
            )
            .grow(1.0)
            .min_w(0.0),
        )
        .child(
            row()
                .key("history-compare-toggle")
                .size(CONTROL_HEIGHT, CONTROL_HEIGHT)
                .center()
                .radius(RADIUS)
                .fill(if active { t.accent } else { t.secondary_btn_bg })
                .border(1.0, if active { t.accent } else { t.border })
                .cursor(Cursor::Pointer)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .hover_fill(if active {
                    t.accent_hover
                } else {
                    t.secondary_btn_hover_bg
                })
                .press_scale(0.96)
                .on_press(move |s: &mut AppState| {
                    s.compare_mode = !s.compare_mode;
                    if !s.compare_mode {
                        s.compare_data = None;
                        return;
                    }
                    let current = s.current_branch_name().to_string();
                    let default = s
                        .selected_repo()
                        .map(|repo| repo.default_branch.clone())
                        .unwrap_or_default();
                    let base = if default.is_empty() || default == current {
                        current
                    } else {
                        default
                    };
                    if let Some(repo_path) = s.active_repo_path() {
                        s.send_bg(BgCommand::CompareBranch {
                            repo_path,
                            base_branch: base,
                        });
                    }
                })
                .child(icon(&icons::GIT_MERGE, 14.0).color(if active {
                    t.text_on_accent
                } else {
                    t.text_secondary
                })),
        )
}

fn compare_bar(s: &AppState, t: &GitTheme) -> El {
    let current = s.current_branch_name();
    let base = s
        .compare_data
        .as_ref()
        .map(|data| data.base_branch.as_str());

    let mut chips = Vec::new();
    for branch in &s.branches {
        if branch.name == current {
            continue;
        }
        let selected = base == Some(branch.name.as_str());
        let name = branch.name.clone();
        chips.push(
            row()
                .key(format!("history-compare-{}", branch.name))
                .h(22.0)
                .px(7.0)
                .max_w(180.0)
                .center()
                .gap(4.0)
                .radius(11.0)
                .fill(if selected {
                    t.accent.alpha(0.14)
                } else {
                    t.raised_bg
                })
                .border(1.0, if selected { t.accent } else { t.border })
                .cursor(Cursor::Pointer)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .hover_fill(if selected {
                    t.accent.alpha(0.2)
                } else {
                    t.box_hover_bg
                })
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.compare_data = None;
                    if let Some(repo_path) = s.active_repo_path() {
                        s.send_bg(BgCommand::CompareBranch {
                            repo_path,
                            base_branch: name.clone(),
                        });
                    }
                })
                .child(icon(&icons::GIT_BRANCH, 12.0).color(if selected {
                    t.link
                } else {
                    t.text_muted
                }))
                .child(
                    text(&branch.short_name)
                        .font(FONT_SM_MEDIUM)
                        .color(t.text)
                        .truncate(),
                ),
        );
    }

    let (behind, ahead) = match s.compare_data.as_ref() {
        Some(data) => (Some(data.behind.len()), Some(data.ahead.len())),
        None => (None, None),
    };
    let behind_label = match behind {
        Some(count) => format!("Behind ({count})"),
        None => "Behind".to_string(),
    };
    let ahead_label = match ahead {
        Some(count) => format!("Ahead ({count})"),
        None => "Ahead".to_string(),
    };

    let mut bar = col()
        .key("history-compare-bar")
        .w_full()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    if !chips.is_empty() {
        bar = bar.child(
            row()
                .key("history-compare-branches")
                .w_full()
                .h(32.0)
                .scroll_x()
                .child(
                    row()
                        .h_full()
                        .items_center()
                        .gap(4.0)
                        .px(SPACING)
                        .children(chips),
                ),
        );
    }
    bar.child(
        row()
            .key("history-compare-tabs")
            .w_full()
            .h(TAB_BAR_HEIGHT)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
            .child(compare_tab(
                t,
                "history-compare-behind-tab",
                behind_label,
                CompareTab::Behind,
                s.compare_tab == CompareTab::Behind,
            ))
            .child(theme::v_divider(t))
            .child(compare_tab(
                t,
                "history-compare-ahead-tab",
                ahead_label,
                CompareTab::Ahead,
                s.compare_tab == CompareTab::Ahead,
            )),
    )
}

fn compare_tab(t: &GitTheme, key: &str, label: String, target: CompareTab, selected: bool) -> El {
    col()
        .key(key)
        .grow(1.0)
        .h(TAB_BAR_HEIGHT)
        .fill(t.tab_bg)
        .hover_fill(t.tab_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| s.compare_tab = target)
        .child(
            row().grow(1.0).w_full().center().child(
                text(label)
                    .font(if selected { FONT_UI_SEMIBOLD } else { FONT_UI })
                    .color(if selected { t.text } else { t.text_secondary }),
            ),
        )
        .child(
            el().w_full()
                .h(if selected { 2.0 } else { 0.0 })
                .fill(t.tab_active_bar)
                .motion(SPRING_TAB),
        )
}

fn load_older_button(s: &AppState, t: &GitTheme) -> El {
    let skip = s.commits.len();
    let query = s.history_filter.text.trim();
    let query = (!query.is_empty()).then(|| query.to_string());
    row()
        .key("history-load-older")
        .w_full()
        .h(36.0)
        .center()
        .fill(t.box_alt_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .cursor(Cursor::Pointer)
        .hover_fill(t.box_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            if let Some(repo_path) = s.active_repo_path() {
                s.send_bg(BgCommand::LoadMoreCommits {
                    repo_path,
                    skip,
                    search_query: query.clone(),
                });
            }
        })
        .child(
            text("Load older commits")
                .font(FONT_UI_MEDIUM)
                .color(t.link),
        )
}

/// Behind commits are missing from the current branch, so the list ends with the merge that
/// brings them in.
fn merge_into_bar(s: &AppState, t: &GitTheme, base: &str) -> El {
    let current = s.current_branch_name().to_string();
    let source_branch = base.to_string();
    row()
        .key("history-compare-merge")
        .w_full()
        .padding(SPACING)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(
            secondary_button(
                t,
                "history-compare-merge-button",
                format!("Merge {base} into {current}"),
                true,
                move |s: &mut AppState, _tx: &mut Tx| {
                    s.merge_preview = None;
                    s.dialog = Dialog::MergeOrRebase {
                        mode: MergeDialogMode::Merge,
                        selected_branch: Some(source_branch.clone()),
                    };
                    if let Some(repo_path) = s.active_repo_path() {
                        s.send_bg(BgCommand::PreviewMerge {
                            repo_path,
                            source_branch: source_branch.clone(),
                        });
                    }
                },
            )
            .w_full(),
        )
}

fn commit_matches(commit: &Commit, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    commit.summary.to_lowercase().contains(query)
        || commit.body.to_lowercase().contains(query)
        || commit.author_name.to_lowercase().contains(query)
        || commit.short_sha.starts_with(query)
        || commit.sha.starts_with(query)
}

/// Loads a commit picked from the list on screen when it lives outside the branch log that
/// `select_commit` searches (Compare's Ahead and Behind commits).
fn load_visible_commit(s: &mut AppState, rows: &Rc<Vec<Commit>>, sha: &str) {
    if s.fixture_mode
        || s.selected_commit_shas.len() != 1
        || s.commits.iter().any(|commit| commit.sha == sha)
    {
        return;
    }
    if let (Some(repo_path), Some(commit)) = (
        s.active_repo_path(),
        rows.iter().find(|commit| commit.sha == sha),
    ) {
        s.send_bg(BgCommand::LoadCommitDetails {
            repo_path,
            commits: vec![commit.clone()],
        });
    }
}

/// Squash rewrites one unbroken run of the log, so a cmd-clicked selection that skips commits
/// cannot be squashed.
fn selection_contiguous(s: &AppState) -> bool {
    let mut positions: Vec<usize> = s
        .selected_commit_shas
        .iter()
        .filter_map(|sha| s.commits.iter().position(|commit| &commit.sha == sha))
        .collect();
    // Compare commits aren't part of the branch log, so leave that selection's Squash alone.
    if positions.len() < s.selected_commit_shas.len() {
        return true;
    }
    positions.sort_unstable();
    positions.windows(2).all(|pair| pair[1] == pair[0] + 1)
}

/// A 50px commit row: the summary line carries the tags and the unpushed arrow at its end, so
/// the attribution line under it (avatar, author, relative time) always reads in full.
fn commit_row(
    s: &AppState,
    t: &GitTheme,
    rows: &Rc<Vec<Commit>>,
    i: usize,
    reorderable: bool,
) -> El {
    let commit = &rows[i];
    let selected = s.selected_commit_shas.iter().any(|sha| sha == &commit.sha);
    let mut dragged = false;
    let mut squash_target = false;
    let mut insert_before = false;
    let mut insert_after = false;
    if let DragState::HistoryCommits {
        shas,
        hover_squash_index,
        hover_reorder_before,
        ..
    } = &s.drag
    {
        dragged = shas.iter().any(|sha| sha == &commit.sha);
        squash_target = *hover_squash_index == Some(i);
        insert_before = *hover_reorder_before == Some(i);
        insert_after = *hover_reorder_before == Some(rows.len()) && i + 1 == rows.len();
    }
    let highlighted = selected || dragged;
    let fg = if highlighted {
        t.text_on_accent
    } else {
        t.text
    };
    let muted = if highlighted {
        t.text_on_accent.alpha(0.8)
    } else {
        t.text_secondary
    };

    let mut summary = row().w_full().h(16.0).center_y().gap(6.0).child(
        text(&commit.summary)
            .font(FONT_UI_SEMIBOLD)
            .color(fg)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );
    if squash_target {
        summary = summary.child(
            row()
                .h(16.0)
                .px(6.0)
                .center()
                .radius(8.0)
                .fill(t.accent)
                .child(
                    text("Squash into this commit")
                        .font(FONT_XS)
                        .color(t.text_on_accent),
                ),
        );
    } else {
        for tag in &commit.tags {
            summary = summary.child(tag_pill(t, tag, highlighted));
        }
        if commit.is_unpushed {
            summary = summary.child(
                row()
                    .size(16.0, 16.0)
                    .center()
                    .child(icon(&icons::ARROW_UP, 12.0).color(muted)),
            );
        }
    }

    let meta = row()
        .w_full()
        .h(16.0)
        .center_y()
        .gap(6.0)
        .child(avatar_badge(&commit.author_name, 16.0))
        .child(
            text(&commit.author_name)
                .font(FONT_SM_MEDIUM)
                .color(muted)
                .truncate()
                .shrink(),
        )
        .child(
            text(format_timestamp(
                commit.author_timestamp,
                s.store.prefs.prefer_absolute_dates,
            ))
            .font(FONT_SM_NUM)
            .color(muted),
        );

    let mut row_el = el()
        .w_full()
        .h(COMMIT_ROW_HEIGHT)
        .fill(if highlighted {
            t.box_selected_active_bg
        } else {
            t.box_bg
        })
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_muted)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(if dragged {
            Cursor::Grab
        } else {
            Cursor::Pointer
        })
        .child(
            col()
                .w_full()
                .h_full()
                .px(SPACING)
                .py(8.0)
                .gap(2.0)
                .justify_start()
                .child(summary)
                .child(meta),
        );
    if !highlighted {
        row_el = row_el.hover_fill(t.box_hover_bg);
    }
    if squash_target {
        row_el = row_el.border(1.0, t.accent);
    }
    if insert_before {
        row_el = row_el.child(el().absolute(0.0, 0.0).w_full().h(2.0).fill(t.accent));
    }
    if insert_after {
        row_el = row_el.child(
            el().absolute(0.0, COMMIT_ROW_HEIGHT - 2.0)
                .w_full()
                .h(2.0)
                .fill(t.accent),
        );
    }

    let sha = commit.sha.clone();
    let press_sha = sha.clone();
    let press_rows = rows.clone();
    row_el = row_el.on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
        let mods = tx.mods();
        s.select_commit(press_sha.clone(), mods.cmd || mods.ctrl, mods.shift);
        load_visible_commit(s, &press_rows, &press_sha);
    });

    let drag_sha = sha.clone();
    let drag_rows = rows.clone();
    row_el = row_el.on_drag(move |s: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
        let row_h = COMMIT_ROW_HEIGHT;
        match drag.phase {
            Phase::Down => {
                let mut shas: Vec<String> = if s
                    .selected_commit_shas
                    .iter()
                    .any(|existing| existing == &drag_sha)
                {
                    drag_rows
                        .iter()
                        .map(|commit| commit.sha.clone())
                        .filter(|sha| s.selected_commit_shas.contains(sha))
                        .collect()
                } else {
                    Vec::new()
                };
                if shas.is_empty() {
                    shas.push(drag_sha.clone());
                }
                let [pointer_x, pointer_y] = drag.window_point();
                s.drag = DragState::HistoryCommits {
                    shas,
                    anchor_index: i,
                    pointer_x,
                    pointer_y,
                    hover_squash_index: None,
                    hover_reorder_before: None,
                    hover_branch_target: pointer_y < top_chrome_height(),
                };
            }
            Phase::Move => {
                let [pointer_x, pointer_y] = drag.window_point();
                let Some((shas, anchor_index)) = (match &s.drag {
                    DragState::HistoryCommits {
                        shas, anchor_index, ..
                    } => Some((shas.clone(), *anchor_index)),
                    _ => None,
                }) else {
                    return;
                };
                let content_y = i as f32 * row_h + drag.y;
                let position = content_y / row_h;
                let over = position.floor();
                let fraction = position - over;
                let over_index = over as isize;
                let count = drag_rows.len();
                let mut hover_squash_index = None;
                let mut hover_reorder_before = None;
                if reorderable {
                    if over_index >= 0 && (over_index as usize) < count {
                        let over_sha = &drag_rows[over_index as usize].sha;
                        if fraction > 0.25
                            && fraction < 0.75
                            && !shas.iter().any(|sha| sha == over_sha)
                        {
                            hover_squash_index = Some(over_index as usize);
                        }
                    }
                    if hover_squash_index.is_none() {
                        let gap = (position.round() as isize).clamp(0, count as isize) as usize;
                        let merges_into_block = (gap > 0
                            && shas.iter().any(|sha| drag_rows[gap - 1].sha == *sha))
                            && (gap < count && shas.iter().any(|sha| drag_rows[gap].sha == *sha));
                        if !merges_into_block {
                            hover_reorder_before = Some(gap);
                        }
                    }
                }
                s.drag = DragState::HistoryCommits {
                    shas,
                    anchor_index,
                    pointer_x,
                    pointer_y,
                    hover_squash_index,
                    hover_reorder_before,
                    hover_branch_target: pointer_y < top_chrome_height(),
                };
            }
            Phase::Up => {
                let DragState::HistoryCommits {
                    shas,
                    hover_squash_index,
                    hover_reorder_before,
                    hover_branch_target,
                    ..
                } = std::mem::replace(&mut s.drag, DragState::None)
                else {
                    return;
                };
                if drag.cancelled() {
                    return;
                }
                if hover_branch_target {
                    let target = s.current_branch_name().to_string();
                    s.dialog = Dialog::CherryPick {
                        shas,
                        target_branch: Some(target),
                    };
                    return;
                }
                if let Some(index) = hover_squash_index {
                    if let Some(target) = drag_rows.get(index)
                        && !shas.iter().any(|sha| sha == &target.sha)
                    {
                        s.modal_field_1.replace_text(target.summary.clone());
                        s.modal_textarea.clear();
                        s.dialog = Dialog::SquashCommits {
                            target_sha: target.sha.clone(),
                            source_shas: shas.clone(),
                        };
                    }
                    return;
                }
                if let Some(gap) = hover_reorder_before
                    && let Some(repo_path) = s.active_repo_path()
                {
                    // The move lands above the row before the gap: gap 0 is the newest commit
                    // (the end of the rebase todo), a gap takes the row above it as "before".
                    let before_sha = if gap == 0 {
                        None
                    } else {
                        drag_rows.get(gap - 1).map(|commit| commit.sha.clone())
                    };
                    s.send_bg(BgCommand::ReorderCommits {
                        repo_path,
                        moved_shas: shas,
                        before_sha,
                    });
                }
            }
        }
    });

    let menu_sha = sha.clone();
    let menu_rows = rows.clone();
    row_el.on_secondary_press(move |s: &mut AppState, press: PointerPress, _tx: &mut Tx| {
        if !s
            .selected_commit_shas
            .iter()
            .any(|existing| existing == &menu_sha)
        {
            s.select_commit(menu_sha.clone(), false, false);
        }
        load_visible_commit(s, &menu_rows, &menu_sha);
        let head_commit = s.commits.first();
        let head = head_commit
            .map(|commit| commit.sha == menu_sha)
            .unwrap_or(false);
        let can_undo = head
            && head_commit
                .map(|commit| commit.is_unpushed)
                .unwrap_or(false);
        let multi = s.selected_commit_shas.len() > 1 && selection_contiguous(s);
        let on_github = s
            .selected_repo()
            .and_then(|repo| repo.github_owner_repo())
            .is_some();
        let selected = s.selected_commit_shas.clone();
        let sha = menu_sha.clone();
        s.context_menu = Some(ContextMenuState {
            x: press.x,
            y: press.y,
            items: vec![
                menu_item("Amend commit", head, ContextMenuAction::AmendCommit),
                menu_item("Undo commit", can_undo, ContextMenuAction::UndoCommit),
                ContextMenuItem::Separator,
                menu_item(
                    "Reset to commit (mixed)",
                    true,
                    ContextMenuAction::ResetCommit(sha.clone(), ResetMode::Mixed),
                ),
                menu_item(
                    "Reset to commit (soft)",
                    true,
                    ContextMenuAction::ResetCommit(sha.clone(), ResetMode::Soft),
                ),
                menu_item(
                    "Checkout commit",
                    true,
                    ContextMenuAction::CheckoutCommit(sha.clone()),
                ),
                ContextMenuItem::Separator,
                menu_item(
                    "Squash selected commits",
                    multi,
                    ContextMenuAction::SquashSelectedCommits,
                ),
                menu_item(
                    "Cherry-pick commit",
                    true,
                    ContextMenuAction::CherryPickCommits(selected),
                ),
                menu_item(
                    "Revert commit",
                    true,
                    ContextMenuAction::RevertCommit(sha.clone()),
                ),
                ContextMenuItem::Separator,
                menu_item(
                    "Create branch from commit",
                    true,
                    ContextMenuAction::CreateBranchFromCommit(sha.clone()),
                ),
                menu_item(
                    "Create tag on commit",
                    true,
                    ContextMenuAction::CreateTagOnCommit(sha.clone()),
                ),
                ContextMenuItem::Separator,
                menu_item(
                    "Copy SHA",
                    true,
                    ContextMenuAction::CopyCommitSha(sha.clone()),
                ),
                menu_item(
                    "View on GitHub",
                    on_github,
                    ContextMenuAction::ViewCommitOnGitHub(sha),
                ),
            ],
        });
    })
}

fn menu_item(label: &str, enabled: bool, action: ContextMenuAction) -> ContextMenuItem {
    ContextMenuItem::Action {
        label: label.to_string(),
        shortcut: None,
        danger: false,
        enabled,
        action,
    }
}

/// GitHub Desktop's commit summary: the title (with Expand when there is a body), a one-line
/// body preview or the full body, then one metadata line with the author and co-author
/// avatars, the copyable short SHA, the tags, the file count and the line stats.
fn commit_header(s: &AppState, t: &GitTheme, details: &CommitDetails) -> El {
    let commit = &details.commits[0];
    let expanded = s.commit_summary_expanded;
    let body = commit.body.trim();
    let has_body = !body.is_empty();

    let mut title = row().w_full().center_y().gap(8.0).child(
        text(&commit.summary)
            .font(FONT_MD)
            .color(t.text)
            .truncate()
            .grow(1.0)
            .min_w(0.0)
            .selectable(true),
    );
    if has_body {
        title = title.child(
            row()
                .key("history-expand-toggle")
                .h(22.0)
                .pl(4.0)
                .pr(7.0)
                .center()
                .gap(3.0)
                .radius(RADIUS_SM)
                .cursor(Cursor::Pointer)
                .hover_fill(t.hover_overlay)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .on_press(move |s: &mut AppState| {
                    s.commit_summary_expanded = !s.commit_summary_expanded;
                })
                .child(
                    icon(
                        if expanded {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(t.text_secondary),
                )
                .child(
                    text(if expanded { "Collapse" } else { "Expand" })
                        .font(FONT_SM_MEDIUM)
                        .color(t.text_secondary),
                ),
        );
    }

    let mut header = col()
        .key("commit-summary")
        .w_full()
        .fill(t.box_alt_bg)
        .px(16.0)
        .pt(12.0)
        .pb(10.0)
        .gap(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(title);
    if has_body {
        header = header.child(if expanded {
            text(body)
                .font(FONT_UI)
                .color(t.text_secondary)
                .wrap()
                .selectable(true)
        } else {
            text(body.lines().next().unwrap_or_default().to_string())
                .font(FONT_UI)
                .color(t.text_secondary)
                .truncate()
        });
    }

    // Overlapping avatars for the author and every co-author, then the names.
    let mut avatars = row().center_y();
    for (index, name) in std::iter::once(commit.author_name.as_str())
        .chain(commit.co_authors.iter().map(|c| c.name.as_str()))
        .enumerate()
    {
        let mut badge = row()
            .size(18.0, 18.0)
            .radius(9.0)
            .center()
            .fill(t.box_alt_bg)
            .child(avatar_badge(name, 16.0));
        if index > 0 {
            badge = badge.ml(-5.0);
        }
        avatars = avatars.child(badge);
    }
    let mut names = row().gap(4.0).center_y().min_w(0.0).shrink().child(
        text(&commit.author_name)
            .font(FONT_SM_MEDIUM)
            .color(t.text)
            .truncate(),
    );
    for co_author in &commit.co_authors {
        names = names
            .child(text("and").font(FONT_SM).color(t.text_muted))
            .child(
                text(&co_author.name)
                    .font(FONT_SM_MEDIUM)
                    .color(t.text)
                    .truncate(),
            );
    }
    let mut meta = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(avatars)
        .child(names)
        .child(
            text(format!(
                "committed {}",
                format_timestamp(commit.author_timestamp, s.store.prefs.prefer_absolute_dates)
            ))
            .font(FONT_SM)
            .color(t.text_secondary),
        )
        .child(row().grow(1.0).min_w(8.0))
        .child(sha_pill(t, &commit.short_sha, commit.sha.clone()));
    for tag in &commit.tags {
        meta = meta.child(tag_pill(t, tag, false));
    }
    meta = meta.child(commit_stats(t, details));
    header.child(meta)
}

fn multi_commit_header(s: &AppState, t: &GitTheme, details: &CommitDetails) -> El {
    let count = details.commits.len();
    let contiguous = selection_contiguous(s);
    let all_shas: Vec<String> = details
        .commits
        .iter()
        .map(|commit| commit.sha.clone())
        .collect();
    let target_sha = all_shas.last().cloned().unwrap_or_default();
    let target_summary = details
        .commits
        .last()
        .map(|commit| commit.summary.clone())
        .unwrap_or_default();
    let source_shas = all_shas[..all_shas.len().saturating_sub(1)].to_vec();
    let cherry_pick_shas = all_shas;

    let mut header = col()
        .key("commit-summary")
        .w_full()
        .fill(t.box_alt_bg)
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text(format!("{count} commits selected"))
                        .font(FONT_MD)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(secondary_button(
                    t,
                    "history-squash-selected",
                    "Squash",
                    contiguous,
                    move |s: &mut AppState, _tx: &mut Tx| {
                        s.modal_field_1.replace_text(target_summary.clone());
                        s.modal_textarea.clear();
                        s.dialog = Dialog::SquashCommits {
                            target_sha: target_sha.clone(),
                            source_shas: source_shas.clone(),
                        };
                    },
                ))
                .child(secondary_button(
                    t,
                    "history-cherry-pick-selected",
                    "Cherry-pick",
                    true,
                    move |s: &mut AppState, _tx: &mut Tx| {
                        s.dialog = Dialog::CherryPick {
                            shas: cherry_pick_shas.clone(),
                            target_branch: None,
                        };
                    },
                )),
        );
    if !contiguous {
        header = header.child(
            text("Squash needs a contiguous range of commits.")
                .font(FONT_SM)
                .color(t.text_secondary),
        );
    }
    header.child(row().w_full().child(commit_stats(t, details)))
}

/// File count and line stats with tabular numerals.
fn commit_stats(t: &GitTheme, details: &CommitDetails) -> El {
    let files = details.files.len();
    row()
        .center_y()
        .gap(8.0)
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::FILE, 12.0).color(t.text_muted))
                .child(
                    text(format!("{files} file{}", if files == 1 { "" } else { "s" }))
                        .font(FONT_SM_NUM)
                        .color(t.text_secondary),
                ),
        )
        .child(
            text(format!("+{}", details.total_additions))
                .font(FONT_SM_NUM)
                .color(t.diff_add_text),
        )
        .child(
            text(format!("-{}", details.total_deletions))
                .font(FONT_SM_NUM)
                .color(t.diff_del_text),
        )
}

/// The short SHA as a copy button (Rune mono, copy glyph, quiet hover).
fn sha_pill(t: &GitTheme, short_sha: &str, sha: String) -> El {
    row()
        .key("history-sha")
        .h(20.0)
        .px(6.0)
        .center()
        .gap(4.0)
        .radius(RADIUS_SM)
        .fill(t.raised_bg)
        .border(1.0, t.border)
        .cursor(Cursor::Pointer)
        .hover_fill(t.secondary_btn_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .press_scale(0.97)
        .on_press(move |s: &mut AppState| {
            copy_to_clipboard(&sha);
            s.push_toast("Copied commit SHA", false);
        })
        .child(icon(&icons::COPY, 11.0).color(t.text_muted))
        .child(text(short_sha).font(FONT_MONO_SM).color(t.text_secondary))
}

fn tag_pill(t: &GitTheme, tag: &str, on_accent: bool) -> El {
    let (fill, ink) = if on_accent {
        (t.text_on_accent.alpha(0.18), t.text_on_accent)
    } else {
        (t.badge_bg, t.text)
    };
    row()
        .h(16.0)
        .px(5.0)
        .max_w(TAG_PILL_MAX_W)
        .center()
        .gap(3.0)
        .radius(8.0)
        .fill(fill)
        .child(icon(&icons::TAG, 10.0).color(if on_accent { ink } else { t.text_secondary }))
        .child(text(tag).font(FONT_XS).color(ink).truncate())
}

fn commit_files(s: &AppState, t: &GitTheme, details: &CommitDetails) -> El {
    let theme = *t;
    let files = Rc::new(details.files.clone());
    let shas = Rc::new(
        details
            .commits
            .iter()
            .map(|commit| commit.sha.clone())
            .collect::<Vec<String>>(),
    );
    let active = s.active_commit_file.clone();
    let count = files.len();
    let key_files = files.clone();
    let build_files = files.clone();
    let list = col()
        .key("commit-file-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            FILE_ROW_HEIGHT,
            move |_s: &AppState, i: usize| Cow::Owned(format!("commit-file-{}", key_files[i].path)),
            move |_s: &AppState, i: usize| {
                let active = active.as_deref() == Some(build_files[i].path.as_str());
                commit_file_row(&theme, &build_files, &shas, i, active)
            },
        );

    col()
        .key("commit-files")
        .w(s.commit_files_width)
        .h_full()
        .fill(t.bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .child(
            col()
                .key("commit-files-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        )
}

fn commit_file_row(
    t: &GitTheme,
    files: &Rc<Vec<FileChange>>,
    shas: &Rc<Vec<String>>,
    i: usize,
    active: bool,
) -> El {
    let file = &files[i];
    let path = file.path.clone();
    let change = file.clone();
    let commit_shas = shas.clone();

    let label = match file.old_path.as_deref() {
        Some(old) => row()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .center_y()
            .child(theme::path_text(old, t.text_muted, t.text_muted, 530.0).shrink())
            .child(text("→").font(FONT_UI).color(t.text_muted))
            .child(theme::path_text(&file.path, t.text_secondary, t.text, 530.0).grow(1.0)),
        None => theme::path_text(&file.path, t.text_secondary, t.text, 530.0).grow(1.0),
    };

    let mut meta = row()
        .w_full()
        .h_full()
        .px(SPACING)
        .center_y()
        .gap(6.0)
        .child(label);
    if file.additions > 0 {
        meta = meta.child(
            text(format!("+{}", file.additions))
                .font(FONT_SM_NUM)
                .color(t.diff_add_text),
        );
    }
    if file.deletions > 0 {
        meta = meta.child(
            text(format!("-{}", file.deletions))
                .font(FONT_SM_NUM)
                .color(t.diff_del_text),
        );
    }
    meta = meta.child(icon(t.status_icon(file.status), 16.0).color(t.status_color(file.status)));

    el().w_full()
        .h(FILE_ROW_HEIGHT)
        .fill(if active {
            t.box_selected_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active {
            t.box_selected_bg
        } else {
            t.box_hover_bg
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.active_commit_file = Some(path.clone());
            if s.fixture_mode {
                return;
            }
            s.commit_file_diff = None;
            if let Some(repo_path) = s.active_repo_path() {
                s.send_bg(BgCommand::LoadCommitFileDiff {
                    repo_path,
                    commit_shas: (*commit_shas).clone(),
                    file: change.clone(),
                    hide_whitespace: s.store.prefs.hide_whitespace_history,
                    context_lines: s.diff_context_lines,
                    force_large: false,
                });
            }
        })
        .child(meta)
}

/// A 5px grip centred on the file list's hairline, laid over both panes so there is no gap
/// between them; it lights the hairline in the accent on hover.
fn resize_grip(t: &GitTheme, files_w: f32) -> El {
    el().key("commit-files-resize-grip")
        .absolute(files_w - 3.0, 0.0)
        .w(5.0)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .hover_fill(t.accent.alpha(0.45))
        .hover_motion(HOVER_IN, HOVER_OUT)
        .on_drag(
            |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| match drag.phase {
                Phase::Down => {
                    s.dragging_commit_files_resize = true;
                    drag.data = s.commit_files_width;
                }
                Phase::Move => {
                    tx.instant();
                    let next = (drag.data + drag.dx).clamp(COMMIT_FILES_MIN_W, COMMIT_FILES_MAX_W);
                    if (next - s.commit_files_width).abs() > 0.5 {
                        s.commit_files_width = next;
                    }
                }
                Phase::Up => {
                    s.dragging_commit_files_resize = false;
                    if drag.cancelled() {
                        s.commit_files_width = drag.data;
                        return;
                    }
                    s.store.prefs.commit_files_width = s.commit_files_width.round() as u32;
                    s.save_prefs();
                }
            },
        )
}
