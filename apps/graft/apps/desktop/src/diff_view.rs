//! Virtualized diff pane: file header + Diff Options popover (Unified/Split, Hide Whitespace,
//! Show Check Marks), GitHub Desktop's gutter (selection bar, old and new line numbers, a crisp
//! hairline) pinned while long lines scroll sideways, Rune syntax colours with word-level
//! highlights, Image Diff (2-Up, Swipe, Onion Skin, Difference), Binary/Submodule/Large-file
//! cards, and the Stash Diff Viewer.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use git_core::{
    DiffHunk, DiffLayoutMode, DiffLine, DiffLineKind, FileChange, FileDiffData, FileDiffKind,
    FileStatusKind, ImageBlob, ImageDiffMode, StashEntry,
};
use rune::{
    Color, Cursor, Drag, El, GrowthSpec, Icon, Phase, Pixels, PointerPress, ScrollSpec, Span,
    SurfaceFit, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::syntax::SyntaxTheme;

use crate::icons;
use crate::state::{
    AppState, BgCommand, ContextMenuAction, ContextMenuItem, ContextMenuState, Dialog, DragState,
};
use crate::theme::{
    self, DIFF_LINE_HEIGHT, FILE_ROW_HEIGHT, FONT_DIFF, FONT_DIFF_NUM, FONT_MD, FONT_SM,
    FONT_SM_NUM, FONT_SM_SEMIBOLD, FONT_UI, FONT_UI_MEDIUM, FONT_UI_SEMIBOLD, FONT_XS, GitTheme,
    HOVER_IN, HOVER_OUT, MONO_ADVANCE, RADIUS, RADIUS_SM, SPACING, SPRING_POPOVER,
};

const FILE_HEADER_HEIGHT: f32 = 32.0;
/// Gutter columns: the interactive selection bar, then the old and new line numbers.
const SELECTION_W: f32 = 18.0;
const LINE_NUMBER_W: f32 = 42.0;
/// The +/- column right of the gutter hairline, and the breathing room after the longest line.
const SIGN_W: f32 = 18.0;
const CODE_PAD_R: f32 = 32.0;
const EXPAND_CONTEXT_LINES: u32 = 20;
const WHOLE_FILE_CONTEXT_LINES: u32 = 100_000;
const DIFF_OPTIONS_W: f32 = 276.0;
const IMAGE_STAGE_HEIGHT: f32 = 360.0;
/// Flattened diffs kept across repaints, enough for the Changes and History panes.
const FLATTEN_CACHE_CAPACITY: usize = 8;

/// Render the Changes-tab right pane (either Stash diff, Multi-file selection, or active file diff).
pub fn changes_diff_pane(s: &AppState, t: &GitTheme) -> El {
    if s.viewing_stash {
        return stash_diff_pane(s, t);
    }
    if s.selected_change_paths.len() > 1 {
        return multiple_files_pane(s, t);
    }
    let file = s
        .active_change_path
        .as_ref()
        .and_then(|path| s.status.files.iter().find(|f| &f.path == path));
    let diff = s
        .active_diff
        .as_ref()
        .filter(|diff| s.active_change_path.as_deref() == Some(diff.path.as_str()));
    render_file_diff(s, t, file, diff, true)
}

/// Render a diff viewer for a single file (interactive partial-staging gutter when interactive is true).
pub fn render_file_diff(
    s: &AppState,
    t: &GitTheme,
    file: Option<&FileChange>,
    diff: Option<&FileDiffData>,
    interactive: bool,
) -> El {
    let Some(path) = diff
        .map(|d| d.path.clone())
        .or_else(|| file.map(|f| f.path.clone()))
    else {
        return col().key("diff-none").w_full().h_full().fill(t.diff_bg);
    };
    let old_path = diff
        .and_then(|d| d.old_path.clone())
        .or_else(|| file.and_then(|f| f.old_path.clone()));
    let status = diff
        .map(|d| d.status)
        .or_else(|| file.map(|f| f.status))
        .unwrap_or(FileStatusKind::Modified);
    let additions = diff
        .map(|d| d.additions)
        .or_else(|| file.map(|f| f.additions))
        .unwrap_or(0);
    let deletions = diff
        .map(|d| d.deletions)
        .or_else(|| file.map(|f| f.deletions))
        .unwrap_or(0);
    let source = diff_source(s, interactive);

    let mut pane = col()
        .key(format!("file-diff-{path}"))
        .w_full()
        .h_full()
        .fill(t.diff_bg)
        .child(file_header(
            s,
            t,
            &path,
            old_path.as_deref(),
            status,
            additions,
            deletions,
        ))
        .child(diff_body(s, t, diff, interactive, source));

    if s.diff_options_open {
        pane = pane.child(diff_options_popover(s, t, source));
    }
    pane
}

/// Where a rendered diff came from, so the Diff Options actions reload the right thing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffSource {
    Changes,
    Stash,
    History,
}

fn diff_source(s: &AppState, interactive: bool) -> DiffSource {
    if s.viewing_stash {
        DiffSource::Stash
    } else if interactive {
        DiffSource::Changes
    } else {
        DiffSource::History
    }
}

/// Reload the current diff with the current context/whitespace options.
fn reload_diff(s: &mut AppState, source: DiffSource, force_large: bool) {
    if s.fixture_mode {
        return;
    }
    let Some(repo_path) = s.active_repo_path() else {
        return;
    };
    match source {
        DiffSource::Stash => {
            let Some(stash) = viewed_stash(s) else { return };
            let Some(file) = stash_file(s, stash).cloned() else {
                return;
            };
            let stash_ref = stash.ref_name.clone();
            let hide_whitespace = s.store.prefs.hide_whitespace_changes;
            s.send_bg(BgCommand::LoadStashFileDiff {
                repo_path,
                stash_ref,
                file,
                hide_whitespace,
            });
        }
        DiffSource::Changes => {
            let Some(path) = s.active_change_path.clone() else {
                return;
            };
            let Some(file) = s.status.files.iter().find(|f| f.path == path).cloned() else {
                return;
            };
            let hide_whitespace = s.store.prefs.hide_whitespace_changes;
            let force_large = force_large || s.force_large_paths.contains(&path);
            s.send_bg(BgCommand::LoadWorkingDiff {
                repo_path,
                file,
                hide_whitespace,
                context_lines: s.diff_context_lines,
                force_large,
            });
        }
        DiffSource::History => {
            let commit_shas = s.selected_commit_shas.clone();
            if commit_shas.is_empty() {
                return;
            }
            let Some(path) = s.active_commit_file.clone() else {
                return;
            };
            let Some(file) = s
                .commit_details
                .as_ref()
                .and_then(|details| details.files.iter().find(|f| f.path == path).cloned())
            else {
                return;
            };
            let hide_whitespace = s.store.prefs.hide_whitespace_history;
            let force_large = force_large || s.force_large_paths.contains(&path);
            s.send_bg(BgCommand::LoadCommitFileDiff {
                repo_path,
                commit_shas,
                file,
                hide_whitespace,
                context_lines: s.diff_context_lines,
                force_large,
            });
        }
    }
}

fn viewed_stash(s: &AppState) -> Option<&StashEntry> {
    let branch = s.status.current_branch.as_deref();
    s.status
        .stashes
        .iter()
        .find(|stash| Some(stash.branch_name.as_str()) == branch)
        .or_else(|| s.status.stashes.first())
}

fn stash_file<'a>(s: &AppState, stash: &'a StashEntry) -> Option<&'a FileChange> {
    let selected = s.active_stash_file.as_deref();
    stash
        .files
        .iter()
        .find(|file| Some(file.path.as_str()) == selected)
        .or_else(|| stash.files.first())
}

/// The muted directory and the bolder file name of a path, as GitHub Desktop's path labels draw it.
fn path_label(t: &GitTheme, path: &str, name_weight: f32) -> El {
    theme::path_text(path, t.text_secondary, t.text, name_weight).shrink()
}

fn file_header(
    s: &AppState,
    t: &GitTheme,
    path: &str,
    old_path: Option<&str>,
    status: FileStatusKind,
    additions: u32,
    deletions: u32,
) -> El {
    let open_path = path.to_string();
    let mut title = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(status_badge(t, status));
    if let Some(old) = old_path {
        title = title
            .child(path_label(t, old, 530.0))
            .child(text("→").font(FONT_UI).color(t.text_muted));
    }
    title = title.child(path_label(t, path, 600.0));

    row()
        .key("diff-file-header")
        .w_full()
        .h(FILE_HEADER_HEIGHT)
        .pl(SPACING)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .fill(t.diff_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(title)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(format!("+{additions}"))
                        .font(FONT_SM_NUM)
                        .color(t.diff_add_text),
                )
                .child(
                    text(format!("-{deletions}"))
                        .font(FONT_SM_NUM)
                        .color(t.diff_del_text),
                ),
        )
        .child(mode_toggle(t, "diff-header-mode", s.store.prefs.diff_mode))
        .child(theme::icon_button(
            t,
            "diff-open-editor",
            &icons::CODE,
            24.0,
            false,
            move |s: &mut AppState| {
                s.execute_context_action(ContextMenuAction::OpenFileInEditor(open_path.clone()));
            },
        ))
        .child(theme::icon_button(
            t,
            "diff-options-gear",
            &icons::GEAR,
            24.0,
            s.diff_options_open,
            |s: &mut AppState| s.diff_options_open = !s.diff_options_open,
        ))
}

fn status_badge(t: &GitTheme, status: FileStatusKind) -> El {
    let color = t.status_color(status);
    row()
        .size(16.0, 16.0)
        .radius(RADIUS_SM)
        .center()
        .fill(color.alpha(0.14))
        .border(1.0, color.alpha(0.28))
        .child(text(status.short_label()).font(FONT_XS).color(color))
}

fn mode_toggle(t: &GitTheme, key: &str, current: DiffLayoutMode) -> El {
    let segment = |suffix: &str, label: &str, target: DiffLayoutMode| {
        theme::segment(t, format!("{key}-{suffix}"), label, current == target).on_press(
            move |s: &mut AppState| {
                if s.store.prefs.diff_mode != target {
                    s.store.prefs.diff_mode = target;
                    s.save_prefs();
                }
            },
        )
    };
    theme::segmented_track(t, key)
        .child(segment("unified", "Unified", DiffLayoutMode::Unified))
        .child(segment("split", "Split", DiffLayoutMode::Split))
}

/// GitHub Desktop's Diff Options popover, hung right under the gear (its right edge on the
/// gear's) and dismissed by a press anywhere outside it, Escape, or its own close button.
fn diff_options_popover(s: &AppState, t: &GitTheme, source: DiffSource) -> El {
    let hide_whitespace = match source {
        DiffSource::History => s.store.prefs.hide_whitespace_history,
        _ => s.store.prefs.hide_whitespace_changes,
    };
    let section = |label: &str| -> El {
        text(label.to_string())
            .font(FONT_SM_SEMIBOLD)
            .color(t.text_secondary)
    };
    let mut body = col()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .child(section("Diff display"))
        .child(row().child(mode_toggle(t, "diff-options-mode", s.store.prefs.diff_mode)))
        .child(section("Whitespace").mt(4.0))
        .child(option_checkbox(
            t,
            "diff-options-whitespace",
            "Hide whitespace changes",
            hide_whitespace,
            move |s: &mut AppState, _tx: &mut Tx| {
                match source {
                    DiffSource::History => {
                        s.store.prefs.hide_whitespace_history =
                            !s.store.prefs.hide_whitespace_history
                    }
                    _ => {
                        s.store.prefs.hide_whitespace_changes =
                            !s.store.prefs.hide_whitespace_changes
                    }
                }
                s.save_prefs();
                reload_diff(s, source, false);
            },
        ));
    if source == DiffSource::Changes && hide_whitespace {
        body = body.child(
            text("Line selection disabled while hiding whitespace")
                .font(FONT_SM)
                .color(t.text_secondary),
        );
    }
    if source == DiffSource::Changes {
        body = body.child(option_checkbox(
            t,
            "diff-options-checkmarks",
            "Show check marks in the gutter",
            s.store.prefs.show_diff_checkmarks,
            |s: &mut AppState, _tx: &mut Tx| {
                s.store.prefs.show_diff_checkmarks = !s.store.prefs.show_diff_checkmarks;
                s.save_prefs();
            },
        ));
    }
    body = body.child(
        theme::secondary_button(
            t,
            "diff-options-expand-file",
            "Expand whole file",
            true,
            move |s: &mut AppState, _tx: &mut Tx| {
                s.diff_context_lines = WHOLE_FILE_CONTEXT_LINES;
                s.diff_options_open = false;
                reload_diff(s, source, true);
            },
        )
        .w_full()
        .mt(4.0),
    );

    let head = row()
        .w_full()
        .h(36.0)
        .pl(12.0)
        .pr(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            text("Diff Options")
                .font(FONT_UI_SEMIBOLD)
                .color(t.text)
                .grow(1.0),
        )
        .child(theme::icon_button(
            t,
            "diff-options-close",
            &icons::X,
            22.0,
            false,
            |s: &mut AppState| s.diff_options_open = false,
        ));

    let card = col()
        .key("diff-options")
        .role("dialog")
        .label("Diff Options")
        .modal(true, |s: &mut AppState| s.diff_options_open = false)
        .pin(None, Some(FILE_HEADER_HEIGHT + 4.0), Some(6.0), None)
        .w(DIFF_OPTIONS_W)
        .fill(t.raised_bg)
        .radius(RADIUS)
        .clip_rounded(RADIUS)
        .motion(SPRING_POPOVER)
        .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
        .transition_motion(SPRING_POPOVER, SPRING_POPOVER)
        .child(head)
        .child(body);
    theme::floating(t, card)
}

fn option_checkbox(
    t: &GitTheme,
    key: &str,
    label: &str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + Clone + 'static,
) -> El {
    let row_toggle = on_toggle.clone();
    row()
        .key(format!("{key}-row"))
        .w_full()
        .h(22.0)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| row_toggle(s, tx))
        .child(theme::checkbox(t, key, checked, false, on_toggle))
        .child(
            text(label.to_string())
                .font(FONT_UI)
                .color(t.text)
                .truncate(),
        )
}

fn diff_body(
    s: &AppState,
    t: &GitTheme,
    diff: Option<&FileDiffData>,
    interactive: bool,
    source: DiffSource,
) -> El {
    let Some(diff) = diff else {
        return col()
            .key("diff-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(t.diff_bg);
    };
    match &diff.kind {
        FileDiffKind::Text { hunks, .. } if !hunks.is_empty() => {
            text_diff_body(s, t, diff, interactive, source)
        }
        FileDiffKind::Text { .. } | FileDiffKind::Empty => {
            notice_card(t, &icons::FILE, "Empty file", None)
        }
        FileDiffKind::Image { previous, current } => {
            image_diff_body(s, t, previous.as_ref(), current.as_ref())
        }
        FileDiffKind::Binary { old_size, new_size } => binary_card(t, *old_size, *new_size),
        FileDiffKind::Submodule(submodule) => submodule_card(t, submodule),
        FileDiffKind::LargeText { byte_len } => large_text_card(t, &diff.path, *byte_len, source),
    }
}

fn notice_card(t: &GitTheme, glyph: &'static Icon, title: &str, detail: Option<String>) -> El {
    let mut card = col()
        .key("diff-notice")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(6.0)
        .fill(t.diff_bg)
        .child(icon(glyph, 32.0).color(t.text_muted))
        .child(text(title.to_string()).font(FONT_UI_MEDIUM).color(t.text));
    if let Some(detail) = detail {
        card = card.child(text(detail).font(FONT_SM_NUM).color(t.text_secondary));
    }
    card
}

fn binary_card(t: &GitTheme, old_size: Option<u64>, new_size: Option<u64>) -> El {
    let detail = match (old_size, new_size) {
        (Some(old), Some(new)) => Some(format!("{} → {}", format_bytes(old), format_bytes(new))),
        (Some(old), None) => Some(format_bytes(old)),
        (None, Some(new)) => Some(format_bytes(new)),
        (None, None) => None,
    };
    notice_card(t, &icons::FILE, "Binary file", detail)
}

fn submodule_card(t: &GitTheme, submodule: &git_core::SubmoduleDiff) -> El {
    let detail = match (&submodule.old_oid, &submodule.new_oid) {
        (Some(old), Some(new)) => Some(format!("{} → {}", short_oid(old), short_oid(new))),
        (Some(old), None) => Some(short_oid(old).to_string()),
        (None, Some(new)) => Some(short_oid(new).to_string()),
        (None, None) => None,
    };
    let mut card = notice_card(t, &icons::REPO, "Submodule", detail);
    let mut flags = Vec::new();
    if submodule.has_modified_changes {
        flags.push("modified content");
    }
    if submodule.has_untracked_changes {
        flags.push("untracked content");
    }
    if !flags.is_empty() {
        card = card.child(text(flags.join(", ")).font(FONT_SM).color(t.text_secondary));
    }
    card
}

fn large_text_card(t: &GitTheme, path: &str, byte_len: u64, source: DiffSource) -> El {
    let mut card = notice_card(t, &icons::FILE, "Large file", Some(format_bytes(byte_len)));
    if source != DiffSource::Stash {
        let path = path.to_string();
        card = card.child(theme::secondary_button(
            t,
            "diff-show-large",
            "Show Diff",
            true,
            move |s: &mut AppState, _tx: &mut Tx| {
                s.force_large_paths.insert(path.clone());
                reload_diff(s, source, true);
            },
        ));
    }
    card
}

fn short_oid(oid: &str) -> &str {
    oid.get(..7).unwrap_or(oid)
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let bytes = bytes as f64;
    if bytes < KB {
        format!("{bytes:.0} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes / KB)
    } else {
        format!("{:.1} MB", bytes / MB)
    }
}

fn multiple_files_pane(s: &AppState, t: &GitTheme) -> El {
    let files: Vec<&FileChange> = s
        .status
        .files
        .iter()
        .filter(|f| s.selected_change_paths.contains(f.path.as_str()))
        .collect();
    let additions: u32 = files.iter().map(|f| f.additions).sum();
    let deletions: u32 = files.iter().map(|f| f.deletions).sum();
    col()
        .key("multiple-files")
        .w_full()
        .h_full()
        .center()
        .gap(8.0)
        .fill(t.bg)
        .child(icon(&icons::FILE, 32.0).color(t.text_muted))
        .child(text("Multiple Files Selected").font(FONT_MD).color(t.text))
        .child(
            row()
                .gap(10.0)
                .center()
                .child(
                    text(format!("{} files", files.len()))
                        .font(FONT_UI)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!("+{additions}"))
                        .font(FONT_SM_NUM)
                        .color(t.diff_add_text),
                )
                .child(
                    text(format!("-{deletions}"))
                        .font(FONT_SM_NUM)
                        .color(t.diff_del_text),
                ),
        )
}

fn stash_diff_pane(s: &AppState, t: &GitTheme) -> El {
    let Some(stash) = viewed_stash(s) else {
        return col().key("stash-empty").w_full().h_full().fill(t.diff_bg);
    };
    let file = stash_file(s, stash);
    col()
        .key("stash-diff-pane")
        .w_full()
        .h_full()
        .fill(t.diff_bg)
        .child(stash_header(s, t, stash))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(stash_file_list(s, t, stash))
                .child(
                    render_file_diff(s, t, file, s.active_diff.as_ref(), false)
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full(),
                ),
        )
}

fn stash_header(s: &AppState, t: &GitTheme, stash: &StashEntry) -> El {
    let index = stash.index;
    let branch = stash.branch_name.clone();
    let enabled = !s.stash_in_flight;
    row()
        .key("stash-header")
        .w_full()
        .h(50.0)
        .px(SPACING)
        .gap(SPACING)
        .center_y()
        .fill(t.box_alt_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(icon(&icons::ARCHIVE, 16.0).color(t.text_secondary))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(format!("Stashed changes on {}", stash.branch_name))
                        .font(FONT_UI_SEMIBOLD)
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(stash.message.as_str())
                        .font(FONT_SM)
                        .color(t.text_secondary)
                        .truncate(),
                ),
        )
        .child(theme::danger_button(
            t,
            "stash-discard",
            "Discard",
            enabled,
            move |s: &mut AppState, _tx: &mut Tx| {
                if s.stash_in_flight {
                    return;
                }
                if s.store.prefs.confirm_stash_overwrite {
                    s.dialog = Dialog::ConfirmDiscardStash {
                        index,
                        branch: branch.clone(),
                    };
                } else if let Some(repo_path) = s.active_repo_path() {
                    s.stash_in_flight = true;
                    s.send_bg(BgCommand::DropStash { repo_path, index });
                }
            },
        ))
        .child(theme::primary_button(
            t,
            "stash-restore",
            "Restore",
            enabled,
            move |s: &mut AppState, _tx: &mut Tx| {
                if s.stash_in_flight {
                    return;
                }
                if let Some(repo_path) = s.active_repo_path() {
                    s.stash_in_flight = true;
                    s.send_bg(BgCommand::RestoreStash {
                        repo_path,
                        index,
                        drop_after: true,
                    });
                }
            },
        ))
}

fn stash_file_list(s: &AppState, t: &GitTheme, stash: &StashEntry) -> El {
    col()
        .key("stash-files")
        .w(s.commit_files_width)
        .h_full()
        .fill(t.bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .children(stash.files.iter().map(|file| stash_file_row(s, t, file))),
        )
}

fn stash_file_row(s: &AppState, t: &GitTheme, file: &FileChange) -> El {
    let selected = s.active_stash_file.as_deref() == Some(file.path.as_str());
    let path = file.path.clone();
    let mut row_el = row()
        .key(format!("stash-file-{}", file.path))
        .w_full()
        .h(FILE_ROW_HEIGHT)
        .px(SPACING)
        .gap(6.0)
        .center_y()
        .fill(if selected {
            t.box_selected_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected {
            t.box_selected_bg
        } else {
            t.box_hover_bg
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| {
            s.active_stash_file = Some(path.clone());
            reload_diff(s, DiffSource::Stash, false);
        })
        .child(path_label(t, &file.path, 530.0).grow(1.0));
    if file.additions > 0 {
        row_el = row_el.child(
            text(format!("+{}", file.additions))
                .font(FONT_SM_NUM)
                .color(t.diff_add_text),
        );
    }
    if file.deletions > 0 {
        row_el = row_el.child(
            text(format!("-{}", file.deletions))
                .font(FONT_SM_NUM)
                .color(t.diff_del_text),
        );
    }
    row_el.child(icon(t.status_icon(file.status), 14.0).color(t.status_color(file.status)))
}

#[derive(Clone)]
struct DiffRow {
    flat: usize,
    kind: DiffLineKind,
    old_line: Option<u32>,
    new_line: Option<u32>,
    text: String,
    words: Vec<Range<usize>>,
}

impl From<&DiffLine> for DiffRow {
    fn from(line: &DiffLine) -> Self {
        Self {
            flat: line.flat_index,
            kind: line.kind,
            old_line: line.old_line,
            new_line: line.new_line,
            text: line.text.clone(),
            words: line.word_highlights.clone(),
        }
    }
}

enum FlatDiffRow {
    HunkHeader {
        hunk: usize,
        header: String,
        can_expand: bool,
    },
    UnifiedLine(DiffRow),
    SplitPair(Option<DiffRow>, Option<DiffRow>),
}

impl FlatDiffRow {
    fn key(&self) -> String {
        match self {
            Self::HunkHeader { hunk, .. } => format!("h{hunk}"),
            Self::UnifiedLine(line) => format!("u{}", line.flat),
            Self::SplitPair(old, new) => {
                let anchor = old.as_ref().or(new.as_ref()).map_or(0, |line| line.flat);
                format!("s{anchor}")
            }
        }
    }
}

fn flatten_rows(diff: &FileDiffData, mode: DiffLayoutMode) -> Vec<FlatDiffRow> {
    let FileDiffKind::Text { hunks, .. } = &diff.kind else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (index, hunk) in hunks.iter().enumerate() {
        rows.push(FlatDiffRow::HunkHeader {
            hunk: index,
            header: hunk.header.clone(),
            can_expand: hunk.can_expand_up || hunk.can_expand_down,
        });
        match mode {
            DiffLayoutMode::Unified => {
                for line in &hunk.lines {
                    if line.kind != DiffLineKind::HunkHeader {
                        rows.push(FlatDiffRow::UnifiedLine(DiffRow::from(line)));
                    }
                }
            }
            DiffLayoutMode::Split => push_split_rows(&mut rows, &hunk.lines),
        }
    }
    rows
}

/// The flattened rows of one diff layout, with the row key of each precomputed: a repaint for
/// a keystroke elsewhere (the commit summary, say) reuses them instead of flattening the diff
/// and naming every row again.
struct FlattenedDiff {
    path: String,
    revision: u64,
    mode: DiffLayoutMode,
    interactive: bool,
    stamp: DiffStamp,
    rows: Rc<Vec<FlatDiffRow>>,
    keys: Rc<Vec<String>>,
}

/// The allocations a text diff was parsed into. A reload builds a fresh patch and hunks even
/// when `diff_revision` has not moved, so their addresses tell two diffs of one path apart
/// without hashing every line on each repaint.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DiffStamp {
    patch: (usize, usize),
    hunks: (usize, usize),
}

impl DiffStamp {
    fn of(diff: &FileDiffData) -> Self {
        let hunks: &[DiffHunk] = match &diff.kind {
            FileDiffKind::Text { hunks, .. } => hunks,
            _ => &[],
        };
        Self {
            patch: (diff.raw_patch.as_ptr() as usize, diff.raw_patch.len()),
            hunks: (hunks.as_ptr() as usize, hunks.len()),
        }
    }
}

thread_local! {
    static FLATTENED_DIFFS: RefCell<Vec<Rc<FlattenedDiff>>> = const { RefCell::new(Vec::new()) };
}

fn flattened_diff(
    diff: &FileDiffData,
    revision: u64,
    mode: DiffLayoutMode,
    interactive: bool,
) -> Rc<FlattenedDiff> {
    let stamp = DiffStamp::of(diff);
    let cached = FLATTENED_DIFFS.with_borrow(|cache| {
        cache
            .iter()
            .find(|flat| {
                flat.path == diff.path
                    && flat.revision == revision
                    && flat.mode == mode
                    && flat.interactive == interactive
                    && flat.stamp == stamp
            })
            .cloned()
    });
    if let Some(flat) = cached {
        return flat;
    }
    let rows = flatten_rows(diff, mode);
    let keys = rows.iter().map(FlatDiffRow::key).collect();
    let flat = Rc::new(FlattenedDiff {
        path: diff.path.clone(),
        revision,
        mode,
        interactive,
        stamp,
        rows: Rc::new(rows),
        keys: Rc::new(keys),
    });
    FLATTENED_DIFFS.with_borrow_mut(|cache| {
        if cache.len() >= FLATTEN_CACHE_CAPACITY {
            cache.remove(0);
        }
        cache.push(Rc::clone(&flat));
    });
    flat
}

fn push_split_rows(rows: &mut Vec<FlatDiffRow>, lines: &[DiffLine]) {
    let mut index = 0;
    while index < lines.len() {
        match lines[index].kind {
            DiffLineKind::Context => {
                let line = DiffRow::from(&lines[index]);
                rows.push(FlatDiffRow::SplitPair(Some(line.clone()), Some(line)));
                index += 1;
            }
            DiffLineKind::Removed => {
                let start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Removed {
                    index += 1;
                }
                let removed = &lines[start..index];
                let added_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Added {
                    index += 1;
                }
                let added = &lines[added_start..index];
                for offset in 0..removed.len().max(added.len()) {
                    rows.push(FlatDiffRow::SplitPair(
                        removed.get(offset).map(DiffRow::from),
                        added.get(offset).map(DiffRow::from),
                    ));
                }
            }
            DiffLineKind::Added => {
                let start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Added {
                    index += 1;
                }
                for line in &lines[start..index] {
                    rows.push(FlatDiffRow::SplitPair(None, Some(DiffRow::from(line))));
                }
            }
            DiffLineKind::HunkHeader => index += 1,
        }
    }
}

#[derive(Clone)]
struct DiffSelection {
    path: Rc<str>,
    all: Rc<Vec<usize>>,
    unified: Rc<Vec<Option<usize>>>,
    old: Rc<Vec<Option<usize>>>,
    new: Rc<Vec<Option<usize>>>,
}

fn build_selection(
    diff: &FileDiffData,
    mode: DiffLayoutMode,
    rows: &[FlatDiffRow],
) -> DiffSelection {
    let (unified, old, new) = match mode {
        DiffLayoutMode::Unified => (
            rows.iter()
                .map(|row| match row {
                    FlatDiffRow::UnifiedLine(line) => Some(line.flat),
                    _ => None,
                })
                .collect(),
            Vec::new(),
            Vec::new(),
        ),
        DiffLayoutMode::Split => (
            Vec::new(),
            rows.iter()
                .map(|row| match row {
                    FlatDiffRow::SplitPair(old, _) => old.as_ref().map(|line| line.flat),
                    _ => None,
                })
                .collect(),
            rows.iter()
                .map(|row| match row {
                    FlatDiffRow::SplitPair(_, new) => new.as_ref().map(|line| line.flat),
                    _ => None,
                })
                .collect(),
        ),
    };
    DiffSelection {
        path: Rc::from(diff.path.as_str()),
        all: Rc::new(diff.diffable_line_indices()),
        unified: Rc::new(unified),
        old: Rc::new(old),
        new: Rc::new(new),
    }
}

/// Column geometry for one diff, fixed per render so rows never reflow while they scroll.
#[derive(Clone, Copy)]
struct DiffMetrics {
    mode: DiffLayoutMode,
    interactive: bool,
    /// Width of the pinned gutter (before its 1px hairline) in unified mode, or of one side's
    /// gutter in split mode.
    gutter_w: f32,
    /// The narrowest a unified row, or one split half, may get: its gutter, the sign column and
    /// the longest line at IBM Plex Mono's fixed advance.
    min_w: f32,
}

impl DiffMetrics {
    fn new(diff: &FileDiffData, mode: DiffLayoutMode, interactive: bool) -> Self {
        let selection_w = if interactive { SELECTION_W } else { 0.0 };
        let numbers = match mode {
            DiffLayoutMode::Unified => 2.0,
            DiffLayoutMode::Split => 1.0,
        };
        let gutter_w = selection_w + numbers * LINE_NUMBER_W;
        let columns = longest_line_columns(diff) as f32;
        let min_w = gutter_w + 1.0 + SIGN_W + columns * MONO_ADVANCE + CODE_PAD_R;
        Self {
            mode,
            interactive,
            gutter_w,
            min_w,
        }
    }

    fn content_w(&self) -> f32 {
        match self.mode {
            DiffLayoutMode::Unified => self.min_w,
            DiffLayoutMode::Split => self.min_w * 2.0,
        }
    }
}

/// Display columns of the longest line (tabs count as four, as the diff draws them).
fn longest_line_columns(diff: &FileDiffData) -> usize {
    let FileDiffKind::Text { hunks, .. } = &diff.kind else {
        return 0;
    };
    hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .map(|line| {
            line.text
                .chars()
                .map(|c| if c == '\t' { 4 } else { 1 })
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0)
}

/// Per-row context shared by every row builder.
#[derive(Clone, Copy)]
struct RowCx<'a> {
    t: &'a GitTheme,
    m: DiffMetrics,
    source: DiffSource,
    selection: Option<&'a DiffSelection>,
    language: Option<&'static str>,
    syntax: SyntaxTheme,
}

fn text_diff_body(
    s: &AppState,
    t: &GitTheme,
    diff: &FileDiffData,
    interactive: bool,
    source: DiffSource,
) -> El {
    let mode = s.store.prefs.diff_mode;
    // Hiding whitespace disables partial staging, as GitHub Desktop does.
    let selectable = interactive && !s.store.prefs.hide_whitespace_changes;
    let flat = flattened_diff(diff, s.diff_revision, mode, interactive);
    let count = flat.rows.len();
    let selection = selectable.then(|| build_selection(diff, mode, &flat.rows));
    let language = rune_kit::syntax::lang_for_path(&diff.path);
    let syntax = t.syntax();
    let metrics = DiffMetrics::new(diff, mode, selectable);
    let theme = *t;
    let version = (
        diff.path.as_str(),
        s.diff_revision,
        mode == DiffLayoutMode::Split,
        interactive,
        flat.stamp,
    );
    let key_diff = Rc::clone(&flat);
    let build_diff = Rc::clone(&flat);

    // One viewport scrolls both ways: rows stay a fixed 20px (so drag-selection maps straight
    // to rows) and long lines scroll sideways under the pinned gutter instead of wrapping.
    col()
        .key("diff-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(t.diff_bg)
        .scroll_xy()
        .child(
            // The viewport's own content keeps Rune's "at least as wide as the viewport" rule;
            // the rows inside it floor at the longest line so short diffs still span the pane.
            col().key("diff-rows-frame").w_full().child(
                col()
                    .key("diff-rows")
                    .w_full()
                    .min_w(metrics.content_w())
                    .growth(GrowthSpec::default())
                    .virtual_rows_version(version)
                    .virtual_rows(
                        count,
                        DIFF_LINE_HEIGHT,
                        move |_s: &AppState, index: usize| Cow::Owned(key_diff.keys[index].clone()),
                        move |s: &AppState, index: usize| {
                            let cx = RowCx {
                                t: &theme,
                                m: metrics,
                                source,
                                selection: selection.as_ref(),
                                language,
                                syntax,
                            };
                            render_diff_row(s, cx, &build_diff.rows[index], index)
                        },
                    ),
            ),
        )
}

fn render_diff_row(s: &AppState, cx: RowCx, row: &FlatDiffRow, index: usize) -> El {
    match row {
        FlatDiffRow::HunkHeader {
            hunk,
            header,
            can_expand,
        } => hunk_row(s, cx, *hunk, header, *can_expand),
        FlatDiffRow::UnifiedLine(line) => unified_row(s, cx, index, line),
        FlatDiffRow::SplitPair(old, new) => split_row(s, cx, index, old.as_ref(), new.as_ref()),
    }
}

/// The gutter strip of one row: an opaque fill (so code scrolling sideways passes under it),
/// pinned to the viewport's left edge, closed by a crisp 1px hairline.
fn gutter(t: &GitTheme, width: f32, fill: Color, pinned: bool) -> El {
    let strip = row()
        .w(width + 1.0)
        .h_full()
        .fill(fill)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.diff_border);
    if pinned {
        strip.sticky_left(0.0)
    } else {
        strip
    }
}

fn gutter_bg(t: &GitTheme, kind: Option<DiffLineKind>) -> Color {
    match kind {
        Some(DiffLineKind::Added) => t.diff_add_gutter_bg,
        Some(DiffLineKind::Removed) => t.diff_del_gutter_bg,
        Some(DiffLineKind::HunkHeader) => t.diff_hunk_gutter_bg,
        Some(DiffLineKind::Context) => t.diff_gutter_bg,
        None => t.diff_empty_bg,
    }
}

fn line_bg(t: &GitTheme, kind: DiffLineKind) -> Color {
    match kind {
        DiffLineKind::Added => t.diff_add_bg,
        DiffLineKind::Removed => t.diff_del_bg,
        DiffLineKind::HunkHeader => t.diff_hunk_bg,
        DiffLineKind::Context => t.diff_bg,
    }
}

fn line_is_diffable(kind: DiffLineKind) -> bool {
    matches!(kind, DiffLineKind::Added | DiffLineKind::Removed)
}

fn hunk_row(s: &AppState, cx: RowCx, hunk: usize, header: &str, can_expand: bool) -> El {
    let t = cx.t;
    let source = cx.source;
    let mut strip = gutter(t, cx.m.gutter_w, t.diff_hunk_gutter_bg, true);
    if let Some(selection) = cx.selection {
        let indices = hunk_indices(s, hunk);
        let all = !indices.is_empty()
            && indices
                .iter()
                .all(|flat| selection_has(s, &selection.path, *flat));
        let some = !all
            && indices
                .iter()
                .any(|flat| selection_has(s, &selection.path, *flat));
        let toggle = selection.clone();
        strip = strip.child(
            hunk_selection_cell(t, all, some)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| toggle_hunk(s, &toggle, hunk)),
        );
    }

    let numbers_w = cx.m.gutter_w - if cx.m.interactive { SELECTION_W } else { 0.0 };
    let mut expand = row()
        .key(format!("hunk-expand-{hunk}"))
        .w(numbers_w)
        .h_full()
        .center()
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(icon(&icons::UNFOLD, 12.0).color(t.diff_hunk_text));
    if can_expand {
        expand = expand
            .cursor(Cursor::Pointer)
            .hover_fill(t.hover_overlay)
            .on_press(move |s: &mut AppState| {
                s.diff_context_lines = s.diff_context_lines.saturating_add(EXPAND_CONTEXT_LINES);
                reload_diff(s, source, true);
            });
    } else {
        expand = expand.opacity(0.4);
    }
    strip = strip.child(expand);

    let mut label = row()
        .grow(1.0)
        .h_full()
        .pl(SIGN_W)
        .pr(CODE_PAD_R)
        .center_y()
        .child(
            text(header.to_string())
                .font(FONT_DIFF)
                .color(t.diff_hunk_text)
                .nowrap(),
        );
    if let Some(selection) = cx.selection {
        let toggle = selection.clone();
        label = label
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| toggle_hunk(s, &toggle, hunk));
    }
    let mut row_el = row()
        .w_full()
        .min_w(cx.m.content_w())
        .h(DIFF_LINE_HEIGHT)
        .fill(t.diff_hunk_bg)
        .child(strip)
        .child(label);
    if cx.selection.is_some() {
        row_el = row_el.on_secondary_press(open_line_menu);
    }
    row_el
}

/// The hunk's tri-state toggle, centred in the selection column.
fn hunk_selection_cell(t: &GitTheme, all: bool, some: bool) -> El {
    let active = all || some;
    let mut mark = el()
        .size(12.0, 12.0)
        .radius(3.0)
        .center()
        .fill(if active { t.accent } else { t.raised_bg })
        .border(1.0, if active { t.accent } else { t.border_contrast });
    if all {
        mark = mark.child(icon(&icons::CHECK, 9.0).color(t.text_on_accent));
    } else if some {
        mark = mark.child(el().w(6.0).h(2.0).radius(1.0).fill(t.text_on_accent));
    }
    row().w(SELECTION_W).h_full().center().child(mark)
}

fn unified_row(s: &AppState, cx: RowCx, index: usize, line: &DiffRow) -> El {
    let t = cx.t;
    let mut strip = gutter(t, cx.m.gutter_w, gutter_bg(t, Some(line.kind)), true);
    if let Some(selection) = cx.selection {
        strip = strip.child(if line_is_diffable(line.kind) {
            line_selection_cell(
                s,
                t,
                selection,
                Rc::clone(&selection.unified),
                index,
                line.flat,
            )
        } else {
            el().w(SELECTION_W).h_full()
        });
    }
    strip = strip
        .child(number_cell(t, line.old_line, line.kind))
        .child(number_cell(t, line.new_line, line.kind));
    let mut row_el = row()
        .w_full()
        .min_w(cx.m.min_w)
        .h(DIFF_LINE_HEIGHT)
        .fill(line_bg(t, line.kind))
        .child(strip)
        .child(sign_cell(t, line.kind))
        .child(code_cell(cx, &line.text, &line.words, line.kind));
    if cx.selection.is_some() {
        row_el = row_el.on_secondary_press(open_line_menu);
    }
    row_el
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitSide {
    Old,
    New,
}

fn split_row(
    s: &AppState,
    cx: RowCx,
    index: usize,
    old: Option<&DiffRow>,
    new: Option<&DiffRow>,
) -> El {
    let mut row_el = row()
        .w_full()
        .min_w(cx.m.content_w())
        .h(DIFF_LINE_HEIGHT)
        .child(
            split_half(s, cx, index, old, SplitSide::Old)
                .w_frac(0.5)
                .min_w(cx.m.min_w)
                .h_full(),
        )
        .child(
            split_half(s, cx, index, new, SplitSide::New)
                .w_frac(0.5)
                .min_w(cx.m.min_w)
                .h_full(),
        );
    if cx.selection.is_some() {
        row_el = row_el.on_secondary_press(open_line_menu);
    }
    row_el
}

fn split_half(
    s: &AppState,
    cx: RowCx,
    index: usize,
    line: Option<&DiffRow>,
    side: SplitSide,
) -> El {
    let t = cx.t;
    // A changed line shows on its own side only; the other side stays an empty band.
    let kind = line.map(|line| match (side, line.kind) {
        (SplitSide::Old, DiffLineKind::Added) | (SplitSide::New, DiffLineKind::Removed) => {
            DiffLineKind::Context
        }
        (_, kind) => kind,
    });
    let background = kind.map_or(t.diff_empty_bg, |kind| line_bg(t, kind));
    let mut strip = gutter(t, cx.m.gutter_w, gutter_bg(t, kind), side == SplitSide::Old);
    if let Some(selection) = cx.selection {
        strip = strip.child(match line {
            Some(line) if line_is_diffable(line.kind) => {
                let map = match side {
                    SplitSide::Old => Rc::clone(&selection.old),
                    SplitSide::New => Rc::clone(&selection.new),
                };
                line_selection_cell(s, t, selection, map, index, line.flat)
            }
            _ => el().w(SELECTION_W).h_full(),
        });
    }
    let number = line.and_then(|line| match side {
        SplitSide::Old => line.old_line,
        SplitSide::New => line.new_line,
    });
    strip = strip.child(number_cell(
        t,
        number,
        kind.unwrap_or(DiffLineKind::Context),
    ));
    let mut half = row().fill(background);
    if side == SplitSide::New {
        half = half.border_sides([0.0, 0.0, 0.0, 1.0], t.diff_border);
    }
    half = half
        .child(strip)
        .child(sign_cell(t, kind.unwrap_or(DiffLineKind::Context)));
    match line {
        Some(line) => half.child(code_cell(cx, &line.text, &line.words, line.kind)),
        None => half.child(row().grow(1.0).h_full()),
    }
}

fn number_cell(t: &GitTheme, number: Option<u32>, kind: DiffLineKind) -> El {
    let label = number.map(|number| number.to_string()).unwrap_or_default();
    let color = match kind {
        DiffLineKind::Added => t.diff_line_num.mix(t.diff_add_text, 0.45),
        DiffLineKind::Removed => t.diff_line_num.mix(t.diff_del_text, 0.45),
        _ => t.diff_line_num,
    };
    row()
        .w(LINE_NUMBER_W)
        .h_full()
        .center_y()
        .justify_end()
        .pr(8.0)
        .child(text(label).font(FONT_DIFF_NUM).color(color))
}

fn sign_cell(t: &GitTheme, kind: DiffLineKind) -> El {
    let (sign, color) = match kind {
        DiffLineKind::Added => ("+", t.diff_add_text),
        DiffLineKind::Removed => ("-", t.diff_del_text),
        _ => ("", t.text_muted),
    };
    row()
        .w(SIGN_W)
        .h_full()
        .center()
        .child(text(sign).font(FONT_DIFF).color(color))
}

fn code_cell(cx: RowCx, content: &str, words: &[Range<usize>], kind: DiffLineKind) -> El {
    let t = cx.t;
    let found = rune_kit::syntax::highlight(cx.language, content);
    let mut spans = cx.syntax.spans(&found, 0);
    if let Some(background) = word_background(t, kind) {
        for range in words {
            if range.start < range.end
                && range.end <= content.len()
                && content.is_char_boundary(range.start)
                && content.is_char_boundary(range.end)
            {
                spans.push(Span::new(range.start, range.end).bg(background, 0.0));
            }
        }
    }
    row().grow(1.0).h_full().center_y().pr(CODE_PAD_R).child(
        text(content.to_string())
            .font(FONT_DIFF)
            .color(t.text)
            .spans(spans)
            .span_radius(3.0)
            .nowrap(),
    )
}

fn word_background(t: &GitTheme, kind: DiffLineKind) -> Option<Color> {
    match kind {
        DiffLineKind::Added => Some(t.diff_add_word_bg),
        DiffLineKind::Removed => Some(t.diff_del_word_bg),
        _ => None,
    }
}

fn selection_has(s: &AppState, path: &str, flat: usize) -> bool {
    s.status
        .files
        .iter()
        .find(|file| file.path == path)
        .is_some_and(|file| file.selection.is_line_selected(flat))
}

fn hunk_indices(s: &AppState, hunk: usize) -> Vec<usize> {
    let Some(diff) = s.active_diff.as_ref() else {
        return Vec::new();
    };
    let FileDiffKind::Text { hunks, .. } = &diff.kind else {
        return Vec::new();
    };
    let Some(hunk) = hunks.get(hunk) else {
        return Vec::new();
    };
    hunk.lines
        .iter()
        .filter(|line| line_is_diffable(line.kind))
        .map(|line| line.flat_index)
        .collect()
}

fn toggle_hunk(s: &mut AppState, selection: &DiffSelection, hunk: usize) {
    let indices = hunk_indices(s, hunk);
    if indices.is_empty() {
        return;
    }
    let select = !indices
        .iter()
        .all(|flat| selection_has(s, &selection.path, *flat));
    if let Some(file) = s
        .status
        .files
        .iter_mut()
        .find(|file| file.path.as_str() == &*selection.path)
    {
        file.selection.set_range(&indices, select, &selection.all);
    }
}

/// Right-clicking a diff row offers to discard the changed lines left out of the commit.
fn open_line_menu(s: &mut AppState, press: PointerPress, _tx: &mut Tx) {
    s.context_menu = Some(ContextMenuState {
        x: press.x,
        y: press.y,
        items: vec![ContextMenuItem::Action {
            label: "Discard Selected Lines".to_string(),
            shortcut: None,
            danger: true,
            enabled: true,
            action: ContextMenuAction::DiscardSelectedLines,
        }],
    });
}

/// The 18px selection column of a changed line: a 3px bar on its left edge (accent when the
/// line is in the commit, muted when it is not) and, with check marks on, a centred check in
/// the 15px beside it, clear of the line numbers.
fn line_selection_cell(
    s: &AppState,
    t: &GitTheme,
    selection: &DiffSelection,
    map: Rc<Vec<Option<usize>>>,
    index: usize,
    flat: usize,
) -> El {
    let selected = selection_has(s, &selection.path, flat);
    let show_marks = s.store.prefs.show_diff_checkmarks;
    let path = Rc::clone(&selection.path);
    let all = Rc::clone(&selection.all);
    let mut content = row()
        .w_full()
        .h_full()
        .child(el().w(3.0).h_full().fill(if selected {
            t.diff_selected_bar
        } else {
            t.diff_unselected_bar
        }));
    if show_marks && selected {
        content = content.child(
            row()
                .grow(1.0)
                .h_full()
                .center()
                .child(icon(&icons::CHECK, 10.0).color(t.diff_selected_bar)),
        );
    }
    el().w(SELECTION_W)
        .h_full()
        .cursor(Cursor::Pointer)
        .hover_fill(t.hover_overlay)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .on_drag(move |s: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            drag_select_line(s, drag, &path, &all, &map, index, flat);
        })
        .child(content)
}

fn drag_select_line(
    s: &mut AppState,
    drag: &Drag,
    path: &str,
    all: &[usize],
    map: &[Option<usize>],
    index: usize,
    flat: usize,
) {
    let Some(file_index) = s.status.files.iter().position(|file| file.path == path) else {
        return;
    };
    match drag.phase {
        Phase::Down => {
            let selected = s.status.files[file_index].selection.is_line_selected(flat);
            s.status.files[file_index]
                .selection
                .set_range(&[flat], !selected, all);
            s.drag = DragState::DiffGutterSelect {
                anchor_flat: flat,
                select_value: !selected,
            };
        }
        Phase::Move => {
            let DragState::DiffGutterSelect {
                anchor_flat,
                select_value,
            } = s.drag
            else {
                return;
            };
            let delta = (drag.y / DIFF_LINE_HEIGHT).floor() as isize;
            let Some(mut target_row) = index.checked_add_signed(delta) else {
                return;
            };
            target_row = target_row.min(map.len().saturating_sub(1));
            let target = loop {
                if let Some(flat) = map.get(target_row).copied().flatten() {
                    break Some(flat);
                }
                if target_row == index {
                    break None;
                }
                if target_row > index {
                    target_row -= 1;
                } else {
                    target_row += 1;
                }
            };
            let Some(target) = target else {
                return;
            };
            let (low, high) = if anchor_flat <= target {
                (anchor_flat, target)
            } else {
                (target, anchor_flat)
            };
            let range: Vec<usize> = all
                .iter()
                .copied()
                .filter(|flat| (low..=high).contains(flat))
                .collect();
            s.status.files[file_index]
                .selection
                .set_range(&range, select_value, all);
        }
        Phase::Up => {
            if matches!(s.drag, DragState::DiffGutterSelect { .. }) {
                s.drag = DragState::None;
            }
        }
    }
}

fn image_diff_body(
    s: &AppState,
    t: &GitTheme,
    previous: Option<&ImageBlob>,
    current: Option<&ImageBlob>,
) -> El {
    let previous_pixels = previous.and_then(decoded_pixels);
    let current_pixels = current.and_then(decoded_pixels);
    let mode = s.image_diff_mode;
    let mut body = col()
        .key("image-diff")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(image_mode_toggle(t, mode));
    body = body.child(match mode {
        ImageDiffMode::TwoUp => two_up_stage(t, previous_pixels.as_ref(), current_pixels.as_ref()),
        ImageDiffMode::Swipe => {
            swipe_stage(t, s, previous_pixels.as_ref(), current_pixels.as_ref())
        }
        ImageDiffMode::OnionSkin => {
            onion_stage(t, s, previous_pixels.as_ref(), current_pixels.as_ref())
        }
        ImageDiffMode::Difference => difference_stage(
            t,
            previous,
            current,
            previous_pixels.as_ref(),
            current_pixels.as_ref(),
        ),
    });
    match mode {
        ImageDiffMode::Swipe => {
            body = body.child(image_slider(
                t,
                "image-swipe-slider",
                s.image_swipe_fraction,
                |s: &mut AppState, value| s.image_swipe_fraction = value,
            ));
        }
        ImageDiffMode::OnionSkin => {
            body = body.child(image_slider(
                t,
                "image-onion-slider",
                s.image_onion_opacity,
                |s: &mut AppState, value| s.image_onion_opacity = value,
            ));
        }
        _ => {}
    }
    body.child(image_facts_row(t, previous, current))
}

fn image_mode_toggle(t: &GitTheme, current: ImageDiffMode) -> El {
    let segment = |suffix: &str, label: &str, target: ImageDiffMode| {
        theme::segment(t, format!("image-mode-{suffix}"), label, current == target).on_press(
            move |s: &mut AppState| {
                if s.image_diff_mode != target {
                    s.image_diff_mode = target;
                }
            },
        )
    };
    theme::segmented_track(t, "image-mode")
        .child(segment("two-up", "2-Up", ImageDiffMode::TwoUp))
        .child(segment("swipe", "Swipe", ImageDiffMode::Swipe))
        .child(segment(
            "onion-skin",
            "Onion Skin",
            ImageDiffMode::OnionSkin,
        ))
        .child(segment(
            "difference",
            "Difference",
            ImageDiffMode::Difference,
        ))
}

fn two_up_stage(t: &GitTheme, previous: Option<&Pixels>, current: Option<&Pixels>) -> El {
    row()
        .w_full()
        .h(IMAGE_STAGE_HEIGHT)
        .gap(10.0)
        .child(image_frame(t, previous).w_frac(0.5).min_w(0.0))
        .child(image_frame(t, current).w_frac(0.5).min_w(0.0))
}

fn image_frame(t: &GitTheme, pixels: Option<&Pixels>) -> El {
    let mut frame = el()
        .h_full()
        .fill(t.diff_empty_bg)
        .border(1.0, t.border)
        .clip_rounded(0.0);
    if let Some(pixels) = pixels {
        frame = frame.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }
    frame
}

fn swipe_stage(
    t: &GitTheme,
    s: &AppState,
    previous: Option<&Pixels>,
    current: Option<&Pixels>,
) -> El {
    let fraction = s.image_swipe_fraction.clamp(0.0, 1.0);
    let mut stage = el()
        .key("image-swipe-stage")
        .w_full()
        .h(IMAGE_STAGE_HEIGHT)
        .fill(t.diff_empty_bg)
        .border(1.0, t.border)
        .clip_rounded(0.0)
        .cursor(Cursor::ResizeEw)
        .on_drag(|s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
            if drag.w > 0.0 {
                s.image_swipe_fraction = (drag.x / drag.w).clamp(0.0, 1.0);
                tx.instant();
            }
        });
    // The After image fills the stage; the Before image is stacked over its left part and cut
    // off at the divider, so dragging the slider wipes between the two at the same scale.
    if let Some(pixels) = current {
        stage = stage.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }
    if fraction > 0.0 {
        let mut revealed = el().w_frac(fraction).h_full().clip_rounded(0.0);
        if let Some(pixels) = previous {
            // The clip is a fraction of the stage; the inverse keeps the image inside it at the
            // stage's full width, so both sides letterbox their image identically.
            revealed = revealed.child(
                el().w_frac(1.0 / fraction).h_full().child(
                    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .pixels_fit(pixels, SurfaceFit::Fit),
                ),
            );
        }
        stage = stage.child(
            revealed.child(
                el().pin(None, Some(0.0), Some(0.0), Some(0.0))
                    .w(2.0)
                    .fill(t.border_contrast),
            ),
        );
    }
    stage
}

fn onion_stage(
    t: &GitTheme,
    s: &AppState,
    previous: Option<&Pixels>,
    current: Option<&Pixels>,
) -> El {
    let opacity = s.image_onion_opacity.clamp(0.0, 1.0);
    let mut stage = el()
        .key("image-onion-stage")
        .w_full()
        .h(IMAGE_STAGE_HEIGHT)
        .fill(t.diff_empty_bg)
        .border(1.0, t.border)
        .clip_rounded(0.0);
    if let Some(pixels) = previous {
        stage = stage.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }
    if let Some(pixels) = current {
        stage = stage.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit)
                .opacity(opacity),
        );
    }
    stage
}

fn difference_stage(
    t: &GitTheme,
    previous: Option<&ImageBlob>,
    current: Option<&ImageBlob>,
    previous_pixels: Option<&Pixels>,
    current_pixels: Option<&Pixels>,
) -> El {
    let difference = match (previous, current) {
        (Some(previous), Some(current)) => difference_pixels(previous, current),
        _ => None,
    };
    let shown = difference.as_ref().or(current_pixels).or(previous_pixels);
    let mut stage = el()
        .key("image-difference-stage")
        .w_full()
        .h(IMAGE_STAGE_HEIGHT)
        .fill(t.diff_empty_bg)
        .border(1.0, t.border)
        .clip_rounded(0.0);
    if let Some(pixels) = shown {
        stage = stage.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }
    stage
}

fn image_slider(
    t: &GitTheme,
    key: &str,
    value: f32,
    on_change: impl Fn(&mut AppState, f32) + 'static,
) -> El {
    let value = value.clamp(0.0, 1.0);
    el().key(key)
        .w_full()
        .h(20.0)
        .cursor(Cursor::ResizeEw)
        .on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
            if drag.w > 0.0 {
                on_change(s, (drag.x / drag.w).clamp(0.0, 1.0));
                tx.instant();
            }
        })
        .child(
            row()
                .w_full()
                .h(20.0)
                .items_center()
                .child(row().w_frac(value).h(2.0).fill(t.accent))
                .child(el().w(2.0).h(12.0).fill(t.accent))
                .child(row().w_frac(1.0 - value).h(2.0).fill(t.border_contrast)),
        )
}

fn image_facts_row(t: &GitTheme, previous: Option<&ImageBlob>, current: Option<&ImageBlob>) -> El {
    let mut row_el = row().w_full().gap(8.0).center_y();
    match (previous, current) {
        (Some(previous), Some(current)) => {
            row_el = row_el
                .child(
                    text(image_facts(previous))
                        .font(FONT_SM_NUM)
                        .color(t.text_secondary),
                )
                .child(text("→").font(FONT_SM).color(t.text_muted))
                .child(
                    text(image_facts(current))
                        .font(FONT_SM_NUM)
                        .color(t.text_secondary),
                );
        }
        (Some(blob), None) | (None, Some(blob)) => {
            row_el = row_el.child(
                text(image_facts(blob))
                    .font(FONT_SM_NUM)
                    .color(t.text_secondary),
            );
        }
        (None, None) => {}
    }
    row_el
}

fn image_facts(blob: &ImageBlob) -> String {
    format!(
        "{} × {} · {}",
        blob.width,
        blob.height,
        format_bytes(blob.byte_len)
    )
}

thread_local! {
    static IMAGE_CACHE: RefCell<HashMap<u64, Pixels>> = RefCell::new(HashMap::new());
    static DIFFERENCE_CACHE: RefCell<HashMap<u64, Pixels>> = RefCell::new(HashMap::new());
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn decoded_pixels(blob: &ImageBlob) -> Option<Pixels> {
    let key = content_hash(&blob.bytes);
    if let Some(pixels) = IMAGE_CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(pixels);
    }
    let image = image::load_from_memory(&blob.bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    let pixels = Pixels::new();
    pixels.set(width, height, image.into_raw());
    IMAGE_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(key, pixels.clone());
    });
    Some(pixels)
}

fn difference_pixels(previous: &ImageBlob, current: &ImageBlob) -> Option<Pixels> {
    let key = content_hash(&previous.bytes) ^ content_hash(&current.bytes).rotate_left(17);
    if let Some(pixels) = DIFFERENCE_CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(pixels);
    }
    let previous = image::load_from_memory(&previous.bytes).ok()?.to_rgba8();
    let current = image::load_from_memory(&current.bytes).ok()?.to_rgba8();
    let previous = if previous.dimensions() == current.dimensions() {
        previous
    } else {
        image::imageops::resize(
            &previous,
            current.width(),
            current.height(),
            image::imageops::FilterType::Triangle,
        )
    };
    let mut rgba = Vec::with_capacity(current.as_raw().len());
    for (before, after) in previous.pixels().zip(current.pixels()) {
        let delta = (u16::from(before[0].abs_diff(after[0]))
            + u16::from(before[1].abs_diff(after[1]))
            + u16::from(before[2].abs_diff(after[2])))
            / 3;
        let value = delta as u8;
        rgba.extend_from_slice(&[value, value, value, 255]);
    }
    let pixels = Pixels::new();
    pixels.set(current.width(), current.height(), rgba);
    DIFFERENCE_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= 4 {
            cache.clear();
        }
        cache.insert(key, pixels.clone());
    });
    Some(pixels)
}
