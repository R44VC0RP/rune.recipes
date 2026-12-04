//! All GitHub Desktop modal dialogs, PR Checks popover, Context Menu overlay,
//! Top Banners (Merge/Rebase/Cherry-pick in progress, Push rejected), and Toast stack.

use std::path::{Path, PathBuf};

use git_core::*;
use rune::{
    Align, Color, Cursor, El, FileDialogOptions, Icon, ScrollSpec, Side, TextEdit, Transition, col,
    el, icon, row, text, text_input,
};

use crate::icons;
use crate::state::{
    AppState, Banner, BgCommand, CloneTab, ContextMenuItem, Dialog, MergeDialogMode,
    RepoSettingsTab, SettingsTab,
};
use crate::theme::{
    self, CONTROL_HEIGHT, FONT_LG, FONT_MD, FONT_MONO_SM, FONT_SM, FONT_SM_NUM, FONT_SM_SEMIBOLD,
    FONT_UI, FONT_UI_MEDIUM, FONT_UI_SEMIBOLD, GitTheme, HOVER_IN, HOVER_OUT, RADIUS, RADIUS_SM,
    SPRING_POPOVER,
};

/// GitHub Desktop's dialog header height (.dialog-header: 50px, a hairline under it).
const DIALOG_HEADER_HEIGHT: f32 = 50.0;
/// Rune's large radius for modal cards.
const DIALOG_RADIUS: f32 = 10.0;

fn dismiss_dialog(s: &mut AppState) {
    s.dialog = Dialog::None;
    s.merge_preview = None;
}

fn dialog_scrim(t: &GitTheme, card: El) -> El {
    el().key("dialog-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(t.overlay_scrim)
        .child(card)
}

/// A modal card: Rune's raised surface and overlay elevation, headed by GitHub Desktop's 50px
/// title bar (14px semibold title, a close button at the top right, a 1px hairline under it).
fn dialog_card(t: &GitTheme, key: &str, title: &str, width: f32) -> El {
    let header = row()
        .key(format!("{key}-header"))
        .w_full()
        .h(DIALOG_HEADER_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            text(title.to_string())
                .font(FONT_MD)
                .color(t.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .key(format!("{key}-close"))
                .role("button")
                .label("Close")
                .size(24.0, 24.0)
                .center()
                .radius(RADIUS_SM)
                .cursor(Cursor::Pointer)
                .hover_fill(t.hover_overlay)
                .hover_motion(HOVER_IN, HOVER_OUT)
                .press_scale(0.94)
                .on_press(dismiss_dialog)
                .child(icon(&icons::X, 16.0).color(t.text_secondary)),
        );
    let card = col()
        .key(key)
        .role("dialog")
        .label(title)
        .modal(true, dismiss_dialog)
        .w(width)
        .max_h(720.0)
        .fill(t.raised_bg)
        .radius(DIALOG_RADIUS)
        .transition(Transition::scale(0.97).combined(Transition::opacity()))
        .transition_motion(SPRING_POPOVER, SPRING_POPOVER)
        .child(header);
    theme::overlay(t, card)
}

/// The line under a dialog's title bar that says what the dialog does.
fn dialog_subtitle(t: &GitTheme, subtitle: &str) -> El {
    text(subtitle.to_string())
        .font(FONT_UI)
        .color(t.text_secondary)
        .wrap()
}

fn dialog_body() -> El {
    col().w_full().min_h(0.0).padding(20.0).gap(14.0)
}

fn dialog_footer(t: &GitTheme) -> El {
    row()
        .w_full()
        .h(56.0)
        .px(20.0)
        .gap(8.0)
        .center_y()
        .justify_end()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
}

fn cancel_button(t: &GitTheme) -> El {
    theme::secondary_button(t, "dialog-cancel", "Cancel", true, |s: &mut AppState, _| {
        dismiss_dialog(s)
    })
}

fn close_button(t: &GitTheme) -> El {
    theme::secondary_button(t, "dialog-close", "Close", true, |s: &mut AppState, _| {
        dismiss_dialog(s)
    })
}

fn form_field(t: &GitTheme, label: &str, control: El) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(text(label).font(FONT_UI_SEMIBOLD).color(t.text))
        .child(control)
}

/// A path field with GitHub Desktop's Choose… button beside it, which fills the field from the
/// native folder picker.
fn path_field(
    t: &GitTheme,
    label: &str,
    key: &str,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    start: PathBuf,
    access: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    form_field(
        t,
        label,
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                theme::input_box(t, key, edit, placeholder, access)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(theme::secondary_button(
                t,
                format!("{key}-choose"),
                "Choose…",
                true,
                move |s: &mut AppState, tx: &mut rune::Tx| {
                    let typed = access(s).text.trim().to_string();
                    let directory = if typed.is_empty() {
                        start.clone()
                    } else {
                        PathBuf::from(typed)
                    };
                    tx.open_folder(
                        FileDialogOptions {
                            directory: Some(directory),
                            ..Default::default()
                        },
                        move |s: &mut AppState, result, _| match result {
                            Ok(Some(path)) => {
                                access(s).replace_text(path.to_string_lossy().to_string())
                            }
                            Ok(None) => {}
                            Err(err) => tracing::warn!(%err, "failed to choose folder"),
                        },
                    );
                },
            )),
    )
}

fn hint_text(t: &GitTheme, body: impl Into<String>) -> El {
    text(body).font(FONT_SM).color(t.text_muted).wrap()
}

fn h_divider_keyed(t: &GitTheme, key: &str) -> El {
    el().key(key).w_full().h(1.0).my(4.0).fill(t.border)
}

fn search_box(
    t: &GitTheme,
    key: &str,
    edit: &TextEdit,
    placeholder: &str,
    access: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    let k = theme::kit(t.dark);
    let field = row()
        .w_full()
        .h(CONTROL_HEIGHT)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(RADIUS)
        .fill(t.raised_bg)
        .focus_within_ring(1.0, -1.0, t.focus)
        .child(icon(&icons::SEARCH, 12.0).color(t.text_muted))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .center_y()
                .clip_rounded(0.0)
                .child(
                    text_input(edit, FONT_UI)
                        .key(key)
                        .label(placeholder.to_string())
                        .grow(1.0)
                        .min_w(0.0)
                        .single_line()
                        .no_focus_ring()
                        .color(t.text)
                        .placeholder(placeholder, t.text_muted)
                        .caret(t.text, t.accent.alpha(0.35))
                        .on_edit(access),
                ),
        );
    k.elevate(field, k.elevation.input())
}

fn dialog_tab(t: &GitTheme, key: &str, label: &str, active: bool) -> El {
    col()
        .key(key)
        .h(32.0)
        .px(10.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .hover_fill(t.box_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(
            row().grow(1.0).center().child(
                text(label)
                    .font(if active {
                        FONT_UI_SEMIBOLD
                    } else {
                        FONT_UI_MEDIUM
                    })
                    .color(if active { t.text } else { t.text_secondary }),
            ),
        )
        .child(
            el().w_full()
                .h(2.0)
                .fill(if active { t.accent } else { Color::TRANSPARENT }),
        )
}

fn nav_item(
    t: &GitTheme,
    key: &str,
    label: &str,
    glyph: &'static Icon,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .key(key)
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(RADIUS)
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
        .on_press(move |s: &mut AppState| on_press(s))
        .child(icon(glyph, 16.0).color(if active { t.text } else { t.text_secondary }))
        .child(
            text(label)
                .font(if active { FONT_UI_SEMIBOLD } else { FONT_UI })
                .color(if active { t.text } else { t.text_secondary })
                .truncate(),
        )
}

fn radio_dot(t: &GitTheme, selected: bool) -> El {
    let mut dot = el()
        .size(14.0, 14.0)
        .radius(7.0)
        .center()
        .fill(if selected { t.accent } else { t.raised_bg })
        .border(
            1.0,
            if selected {
                t.accent
            } else {
                t.border_contrast
            },
        );
    if selected {
        dot = dot.child(el().size(6.0, 6.0).radius(3.0).fill(t.text_on_accent));
    }
    dot
}

fn radio_row(
    t: &GitTheme,
    key: &str,
    label: String,
    hint: Option<String>,
    selected: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut body = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(label)
            .font(if selected { FONT_UI_SEMIBOLD } else { FONT_UI })
            .color(t.text)
            .truncate(),
    );
    if let Some(hint) = hint {
        body = body.child(text(hint).font(FONT_SM).color(t.text_secondary).wrap());
    }
    row()
        .key(key)
        .w_full()
        .padding(6.0)
        .gap(8.0)
        .items_start()
        .radius(RADIUS_SM)
        .hover_fill(t.box_hover_bg)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| on_press(s))
        .child(radio_dot(t, selected))
        .child(body)
}

fn checkbox_row(
    t: &GitTheme,
    key: &str,
    label: impl Into<String>,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + Clone + 'static,
) -> El {
    let row_toggle = on_toggle.clone();
    row()
        .key(key)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState| row_toggle(s))
        .child(theme::checkbox(
            t,
            format!("{key}-box"),
            checked,
            false,
            move |s: &mut AppState, _| on_toggle(s),
        ))
        .child(text(label).font(FONT_UI).color(t.text).wrap())
}

fn template_list(
    t: &GitTheme,
    key: &str,
    templates: &'static [&'static str],
    selected: usize,
    on_select: impl Fn(&mut AppState, usize) + Clone + 'static,
) -> El {
    let mut list = col()
        .w_full()
        .h(104.0)
        .padding(2.0)
        .gap(1.0)
        .radius(RADIUS_SM)
        .border(1.0, t.border_contrast.alpha(0.55))
        .fill(t.bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for (idx, name) in templates.iter().enumerate() {
        let on = idx == selected;
        let action = on_select.clone();
        list = list.child(
            row()
                .key(format!("{key}-{idx}"))
                .w_full()
                .h(20.0)
                .px(6.0)
                .center_y()
                .radius(2.0)
                .fill(if on {
                    t.box_selected_bg
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if on {
                    t.box_selected_bg
                } else {
                    t.box_hover_bg
                })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| action(s, idx))
                .child(
                    text(*name)
                        .font(if on { FONT_UI_SEMIBOLD } else { FONT_UI })
                        .color(t.text)
                        .truncate(),
                ),
        );
    }
    list
}

fn banner_button(
    t: &GitTheme,
    key: &str,
    label: &str,
    border: Color,
    enabled: bool,
    on_press: impl Fn(&mut AppState, &mut rune::Tx) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .h(24.0)
        .px(10.0)
        .center()
        .radius(RADIUS_SM)
        .fill(Color::TRANSPARENT)
        .border(1.0, border)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(text(label).font(FONT_UI_MEDIUM).color(t.text).truncate());
    if enabled {
        button = button
            .cursor(Cursor::Pointer)
            .hover_fill(t.text.alpha(0.08))
            .press_scale(0.98)
            .on_press_tx(on_press);
    } else {
        button = button.opacity(0.45);
    }
    button
}

fn banner_close_button(t: &GitTheme, key: &str) -> El {
    row()
        .key(key)
        .size(24.0, 24.0)
        .center()
        .radius(RADIUS_SM)
        .cursor(Cursor::Pointer)
        .hover_fill(t.text.alpha(0.08))
        .hover_motion(HOVER_IN, HOVER_OUT)
        .on_press(|s: &mut AppState| s.banner = Banner::None)
        .child(icon(&icons::X, 14.0).color(t.text_secondary))
}

struct BannerTone {
    bg: Color,
    accent: Color,
    border: Color,
}

fn banner_info(t: &GitTheme, title: &str, subtitle: Option<&str>) -> El {
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(text(title).font(FONT_UI_SEMIBOLD).color(t.text).wrap());
    if let Some(subtitle) = subtitle {
        info = info.child(text(subtitle).font(FONT_SM).color(t.text_secondary).wrap());
    }
    info
}

fn banner_row(key: &str, tone: BannerTone, glyph: &'static Icon, info: El, actions: El) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .px(14.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .fill(tone.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], tone.border)
        .child(icon(glyph, 16.0).color(tone.accent))
        .child(info)
        .child(actions)
}

fn operation_conflicts(s: &AppState) -> Vec<ConflictFile> {
    match &s.status.operation {
        RepoOperationState::Merging { conflicts, .. }
        | RepoOperationState::Rebasing { conflicts, .. }
        | RepoOperationState::CherryPicking { conflicts, .. }
        | RepoOperationState::Reverting { conflicts, .. } => conflicts.clone(),
        RepoOperationState::None | RepoOperationState::Bisecting => s
            .status
            .files
            .iter()
            .filter(|f| f.status == FileStatusKind::Conflicted)
            .map(|f| ConflictFile {
                path: f.path.clone(),
                conflict_markers: f.conflict_markers,
                our_status: String::new(),
                their_status: String::new(),
            })
            .collect(),
    }
}

fn repo_name_from_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let segment = trimmed
        .rsplit(['/', ':'])
        .find(|part| !part.is_empty())
        .unwrap_or("repository");
    let name = segment.strip_suffix(".git").unwrap_or(segment);
    if name.is_empty() {
        "repository".to_string()
    } else {
        name.to_string()
    }
}

/// Host of a clone URL's remote, for `https://host/…`, `ssh://git@host/…` and `git@host:…`.
fn clone_url_host(url: &str) -> Option<&str> {
    let rest = url.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, rest)| rest);
    let authority = rest.split('/').next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

fn commit_label(s: &AppState, sha: &str) -> String {
    s.commits
        .iter()
        .find(|c| c.sha == sha)
        .map(|c| format!("{} {}", c.short_sha, c.summary))
        .unwrap_or_else(|| sha.chars().take(7).collect())
}

/// Top banner below the toolbar: in-progress operation, rejected push, or an action result.
pub fn banner_view(s: &AppState, t: &GitTheme) -> Option<El> {
    match &s.banner {
        Banner::None => None,
        Banner::OperationInProgress {
            title,
            subtitle,
            conflict_count,
        } => {
            let op = s.status.operation.clone();
            let has_op = !matches!(op, RepoOperationState::None);
            let continue_op = op.clone();
            let abort_op = op;
            Some(banner_row(
                "banner-operation",
                BannerTone {
                    bg: t.warning_bg,
                    accent: t.warning,
                    border: t.warning_border,
                },
                &icons::ALERT,
                banner_info(t, title.as_str(), Some(subtitle.as_str())),
                row()
                    .gap(6.0)
                    .child(banner_button(
                        t,
                        "banner-resolve",
                        "Resolve Conflicts",
                        t.warning_border,
                        true,
                        |s: &mut AppState, _| s.dialog = Dialog::MergeConflicts,
                    ))
                    .child(banner_button(
                        t,
                        "banner-continue",
                        "Continue",
                        t.warning_border,
                        has_op && *conflict_count == 0,
                        move |s: &mut AppState, _| {
                            if let Some(repo_path) = s.active_repo_path() {
                                s.send_bg(BgCommand::ContinueOp {
                                    repo_path,
                                    op: continue_op.clone(),
                                });
                            }
                        },
                    ))
                    .child(banner_button(
                        t,
                        "banner-abort",
                        "Abort",
                        t.warning_border,
                        has_op,
                        move |s: &mut AppState, _| {
                            if let Some(repo_path) = s.active_repo_path() {
                                s.send_bg(BgCommand::AbortOp {
                                    repo_path,
                                    op: abort_op.clone(),
                                });
                            }
                        },
                    )),
            ))
        }
        Banner::PushRejected { branch } => {
            let subtitle =
                format!("The remote contains work on {branch} that you do not have locally.");
            Some(banner_row(
                "banner-push-rejected",
                BannerTone {
                    bg: t.warning_bg,
                    accent: t.warning,
                    border: t.warning_border,
                },
                &icons::ALERT,
                banner_info(t, "Push rejected", Some(subtitle.as_str())),
                row()
                    .gap(6.0)
                    .child(banner_button(
                        t,
                        "banner-pull",
                        "Pull origin",
                        t.warning_border,
                        true,
                        |s: &mut AppState, _| {
                            if let Some(repo_path) = s.active_repo_path() {
                                s.send_bg(BgCommand::Pull {
                                    repo_path,
                                    rebase: false,
                                });
                            }
                        },
                    ))
                    .child(banner_close_button(t, "banner-push-close")),
            ))
        }
        Banner::Success { message } => Some(banner_row(
            "banner-success",
            BannerTone {
                bg: t.success_bg,
                accent: t.success,
                border: t.success_border,
            },
            &icons::CHECK,
            banner_info(t, message.as_str(), None),
            row().child(banner_close_button(t, "banner-success-close")),
        )),
        Banner::Error { message } => Some(banner_row(
            "banner-error",
            BannerTone {
                bg: t.danger_bg,
                accent: t.danger,
                border: t.danger_border,
            },
            &icons::ALERT,
            banner_info(t, message.as_str(), None),
            row().child(banner_close_button(t, "banner-error-close")),
        )),
    }
}

/// The active modal, dimmed behind a full-window scrim.
pub fn dialog_overlay(s: &AppState, t: &GitTheme) -> Option<El> {
    let card = match &s.dialog {
        Dialog::None => return None,
        Dialog::CloneRepository { tab, selected_url } => {
            clone_repository(s, t, *tab, selected_url.as_deref())
        }
        Dialog::CreateRepository {
            init_readme,
            gitignore_idx,
            license_idx,
        } => create_repository(s, t, *init_readme, *gitignore_idx, *license_idx),
        Dialog::AddLocalRepository => add_local_repository(s, t),
        Dialog::PublishRepository { private } => publish_repository(s, t, *private),
        Dialog::CreateBranch {
            from_commit,
            use_default_branch,
        } => create_branch(s, t, from_commit.as_deref(), *use_default_branch),
        Dialog::RenameBranch { old_name } => rename_branch(s, t, old_name),
        Dialog::DeleteBranch {
            branch_name,
            delete_remote,
        } => delete_branch(t, branch_name, *delete_remote),
        Dialog::MergeOrRebase {
            mode,
            selected_branch,
        } => merge_or_rebase(s, t, *mode, selected_branch.as_deref()),
        Dialog::MergeConflicts => merge_conflicts(s, t),
        Dialog::SwitchBranchDirty {
            target_branch,
            is_remote,
            leave_on_current,
        } => switch_branch_dirty(s, t, target_branch, *is_remote, *leave_on_current),
        Dialog::SquashCommits {
            target_sha,
            source_shas,
        } => squash_commits(s, t, target_sha, source_shas),
        Dialog::CherryPick {
            shas,
            target_branch,
        } => cherry_pick(s, t, shas, target_branch.as_deref()),
        Dialog::CreateWorktree {
            repo_id,
            create_new_branch,
        } => create_worktree(s, t, repo_id.as_ref(), *create_new_branch),
        Dialog::RenameWorktree { old_path, old_name } => rename_worktree(s, t, old_path, old_name),
        Dialog::DeleteWorktree { path, name, force } => delete_worktree(t, path, name, *force),
        Dialog::CreateTag { target_sha } => create_tag(s, t, target_sha),
        Dialog::DiscardChanges { paths, discard_all } => discard_changes(s, t, paths, *discard_all),
        Dialog::ConfirmRemoveRepo { repo_id, name } => confirm_remove_repo(t, repo_id, name),
        Dialog::ConfirmDiscardStash { index, branch } => confirm_discard_stash(t, *index, branch),
        Dialog::ForcePushConfirm { branch } => force_push_confirm(t, branch),
        Dialog::ResetConfirm {
            sha,
            short_sha,
            summary,
            mode,
        } => reset_confirm(s, t, sha, short_sha, summary, *mode),
        Dialog::RepoAlias { repo_id } => repo_alias(s, t, repo_id),
        Dialog::RepositorySettings { tab } => repository_settings(s, t, *tab),
        Dialog::Preferences { tab } => preferences(s, t, *tab),
        Dialog::PrChecks { pr_number } => pr_checks(s, t, *pr_number),
        Dialog::KeyboardShortcuts => keyboard_shortcuts(t),
        Dialog::About => about(t),
    };
    Some(dialog_scrim(t, card))
}

fn clone_repository(s: &AppState, t: &GitTheme, tab: CloneTab, selected_url: Option<&str>) -> El {
    let selected_owned = selected_url.map(str::to_string);
    let clone_tab = |target: CloneTab, label: &str| -> El {
        let url = selected_owned.clone();
        let key = match target {
            CloneTab::GitHubCom => "clone-tab-github",
            CloneTab::Enterprise => "clone-tab-enterprise",
            CloneTab::Url => "clone-tab-url",
        };
        dialog_tab(t, key, label, tab == target).on_press(move |s: &mut AppState| {
            s.dialog = Dialog::CloneRepository {
                tab: target,
                selected_url: url.clone(),
            };
        })
    };

    let description = match tab {
        CloneTab::GitHubCom => "Clone a repository from GitHub.com to your local machine.",
        CloneTab::Enterprise => "Clone a repository from GitHub Enterprise to your local machine.",
        CloneTab::Url => "Clone a repository by URL to your local machine.",
    };

    let mut body = dialog_body().child(dialog_subtitle(t, description)).child(
        row()
            .w_full()
            .gap(2.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
            .child(clone_tab(CloneTab::GitHubCom, "GitHub.com"))
            .child(clone_tab(CloneTab::Enterprise, "Enterprise"))
            .child(clone_tab(CloneTab::Url, "URL")),
    );

    if tab == CloneTab::Url {
        body = body
            .child(form_field(
                t,
                "Repository URL",
                theme::input_box(
                    t,
                    "clone-url",
                    &s.modal_field_1,
                    "https://github.com/owner/repository.git",
                    |s: &mut AppState| &mut s.modal_field_1,
                ),
            ))
            .child(path_field(
                t,
                "Local path",
                "clone-path",
                &s.modal_field_2,
                s.store.prefs.clone_base_dir.to_string_lossy(),
                s.store.prefs.clone_base_dir.clone(),
                |s: &mut AppState| &mut s.modal_field_2,
            ));
    } else {
        let filter = s.clone_filter.text.trim().to_lowercase();
        let repos: Vec<&RemoteRepoInfo> = s
            .remote_repos
            .iter()
            .filter(|r| r.full_name.to_lowercase().contains(&filter))
            .collect();
        let mut list = col()
            .w_full()
            .h(190.0)
            .padding(4.0)
            .gap(1.0)
            .radius(RADIUS_SM)
            .border(1.0, t.border)
            .fill(t.box_bg)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        if repos.is_empty() {
            list = list.child(
                text("No repositories found.")
                    .font(FONT_UI)
                    .color(t.text_muted)
                    .padding(8.0),
            );
        }
        for repo in repos {
            let on = selected_url == Some(repo.clone_url.as_str());
            let clone_url = repo.clone_url.clone();
            let name = repo.name.clone();
            let full_name = repo.full_name.clone();
            let is_private = repo.is_private;
            list = list.child(
                row()
                    .key(format!("clone-repo-{full_name}"))
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(RADIUS_SM)
                    .fill(if on {
                        t.box_selected_bg
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(if on {
                        t.box_selected_bg
                    } else {
                        t.box_hover_bg
                    })
                    .hover_motion(HOVER_IN, HOVER_OUT)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        let destination = s.store.prefs.clone_base_dir.join(&name);
                        s.modal_field_1.replace_text(clone_url.clone());
                        s.modal_field_2
                            .replace_text(destination.to_string_lossy().to_string());
                        s.dialog = Dialog::CloneRepository {
                            tab,
                            selected_url: Some(clone_url.clone()),
                        };
                    })
                    .child(icon(&icons::REPO, 14.0).color(t.text_secondary))
                    .child(
                        text(full_name.clone())
                            .font(FONT_UI)
                            .color(t.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(if is_private {
                        icon(&icons::LOCK, 12.0).color(t.text_muted)
                    } else {
                        el().w(0.0).h(0.0)
                    }),
            );
        }
        body = body
            .child(search_box(
                t,
                "clone-filter",
                &s.clone_filter,
                "Filter your repositories",
                |s: &mut AppState| &mut s.clone_filter,
            ))
            .child(list)
            .child(path_field(
                t,
                "Local path",
                "clone-path",
                &s.modal_field_2,
                s.store.prefs.clone_base_dir.to_string_lossy(),
                s.store.prefs.clone_base_dir.clone(),
                |s: &mut AppState| &mut s.modal_field_2,
            ));
    }

    let url = match tab {
        CloneTab::Url => s.modal_field_1.text.trim().to_string(),
        _ => selected_url.unwrap_or_default().to_string(),
    };
    let enabled = !url.is_empty() && !s.modal_field_2.text.trim().is_empty();

    dialog_card(t, "dialog-clone", "Clone a repository", 540.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "clone-confirm",
                    "Clone",
                    enabled,
                    move |s: &mut AppState, _| {
                        let mut destination = PathBuf::from(s.modal_field_2.text.trim());
                        if destination == s.store.prefs.clone_base_dir {
                            destination = destination.join(repo_name_from_url(&url));
                        }
                        let enterprise_host = clone_url_host(&url).filter(|host| {
                            !host.eq_ignore_ascii_case("github.com")
                                && !host.eq_ignore_ascii_case("www.github.com")
                        });
                        let token = s
                            .account_for_host(enterprise_host)
                            .map(|a| a.token.clone())
                            .filter(|token| !token.is_empty());
                        s.send_bg(BgCommand::CloneRepo {
                            url: url.clone(),
                            destination,
                            token,
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn create_repository(
    s: &AppState,
    t: &GitTheme,
    init_readme: bool,
    gitignore_idx: usize,
    license_idx: usize,
) -> El {
    let gitignores = remote_ops::gitignore_templates();
    let licenses = remote_ops::license_templates();

    let gitignore_select = move |s: &mut AppState, idx: usize| {
        if let Dialog::CreateRepository {
            init_readme,
            license_idx,
            ..
        } = s.dialog.clone()
        {
            s.dialog = Dialog::CreateRepository {
                init_readme,
                gitignore_idx: idx,
                license_idx,
            };
        }
    };
    let license_select = move |s: &mut AppState, idx: usize| {
        if let Dialog::CreateRepository {
            init_readme,
            gitignore_idx,
            ..
        } = s.dialog.clone()
        {
            s.dialog = Dialog::CreateRepository {
                init_readme,
                gitignore_idx,
                license_idx: idx,
            };
        }
    };
    let readme_toggle = move |s: &mut AppState| {
        if let Dialog::CreateRepository {
            init_readme,
            gitignore_idx,
            license_idx,
        } = s.dialog.clone()
        {
            s.dialog = Dialog::CreateRepository {
                init_readme: !init_readme,
                gitignore_idx,
                license_idx,
            };
        }
    };

    let body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Create a new repository on your local machine.",
        ))
        .child(form_field(
            t,
            "Name",
            theme::input_box(
                t,
                "create-name",
                &s.modal_field_1,
                "repository-name",
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ))
        .child(form_field(
            t,
            "Description",
            theme::input_box(
                t,
                "create-desc",
                &s.modal_field_2,
                "Description (optional)",
                |s: &mut AppState| &mut s.modal_field_2,
            ),
        ))
        .child(path_field(
            t,
            "Local path",
            "create-path",
            &s.modal_field_3,
            s.store.prefs.clone_base_dir.to_string_lossy(),
            s.store.prefs.clone_base_dir.clone(),
            |s: &mut AppState| &mut s.modal_field_3,
        ))
        .child(checkbox_row(
            t,
            "create-readme",
            "Initialize this repository with a README",
            init_readme,
            readme_toggle,
        ))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(5.0)
                        .child(text("Git ignore").font(FONT_UI_SEMIBOLD).color(t.text))
                        .child(template_list(
                            t,
                            "create-gitignore",
                            gitignores,
                            gitignore_idx,
                            gitignore_select,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(5.0)
                        .child(text("License").font(FONT_UI_SEMIBOLD).color(t.text))
                        .child(template_list(
                            t,
                            "create-license",
                            licenses,
                            license_idx,
                            license_select,
                        )),
                ),
        );

    let name = s.modal_field_1.text.trim().to_string();
    let base = s.modal_field_3.text.trim().to_string();
    let enabled = !name.is_empty() && !base.is_empty();
    let gitignore = if gitignore_idx > 0 {
        gitignores.get(gitignore_idx).map(|s| s.to_string())
    } else {
        None
    };
    let license = if license_idx > 0 {
        licenses.get(license_idx).map(|s| s.to_string())
    } else {
        None
    };

    dialog_card(t, "dialog-create-repo", "Create a new repository", 540.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "create-confirm",
                    "Create Repository",
                    enabled,
                    move |s: &mut AppState, _| {
                        let name = s.modal_field_1.text.trim().to_string();
                        let path = PathBuf::from(s.modal_field_3.text.trim()).join(&name);
                        let opts = InitRepoOptions {
                            path,
                            name,
                            description: s.modal_field_2.text.trim().to_string(),
                            init_readme,
                            gitignore_template: gitignore.clone(),
                            license_template: license.clone(),
                            default_branch: s.store.prefs.default_branch_name.clone(),
                        };
                        s.send_bg(BgCommand::InitRepo { opts });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn add_local_repository(s: &AppState, t: &GitTheme) -> El {
    let path = s.modal_field_1.text.trim().to_string();
    let body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Add a Git repository from your local file system.",
        ))
        .child(path_field(
            t,
            "Local path",
            "add-local-path",
            &s.modal_field_1,
            "/path/to/repository",
            s.store.prefs.clone_base_dir.clone(),
            |s: &mut AppState| &mut s.modal_field_1,
        ))
        .child(hint_text(
            t,
            "Enter the path to a repository that already exists on your machine.",
        ));
    dialog_card(t, "dialog-add-local", "Add existing repository", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "add-local-confirm",
                    "Add Repository",
                    !path.is_empty(),
                    move |s: &mut AppState, _| {
                        let path = PathBuf::from(s.modal_field_1.text.trim());
                        s.send_bg(BgCommand::AddLocalRepo { path });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn publish_repository(s: &AppState, t: &GitTheme, private: bool) -> El {
    let repo_name = s
        .selected_repo()
        .map(|r| r.name.clone())
        .unwrap_or_default();
    let can_publish = s.active_account().is_some();
    let name = if s.modal_field_1.text.trim().is_empty() {
        repo_name.clone()
    } else {
        s.modal_field_1.text.trim().to_string()
    };
    let fallback_name = repo_name.clone();
    let private_toggle = move |s: &mut AppState| {
        if let Dialog::PublishRepository { private } = s.dialog.clone() {
            s.dialog = Dialog::PublishRepository { private: !private };
        }
    };

    let mut body = dialog_body()
        .child(dialog_subtitle(t, "Publish this repository to GitHub."))
        .child(form_field(
            t,
            "Name",
            theme::input_box(
                t,
                "publish-name",
                &s.modal_field_1,
                repo_name,
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ))
        .child(form_field(
            t,
            "Description",
            theme::input_box(
                t,
                "publish-desc",
                &s.modal_field_2,
                "Description (optional)",
                |s: &mut AppState| &mut s.modal_field_2,
            ),
        ))
        .child(checkbox_row(
            t,
            "publish-private",
            "Keep this code private",
            private,
            private_toggle,
        ));
    if !can_publish {
        body = body.child(hint_text(
            t,
            "Sign in to GitHub to publish this repository.",
        ));
    }

    dialog_card(t, "dialog-publish", "Publish repository", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "publish-confirm",
                    "Publish Repository",
                    can_publish && !name.is_empty(),
                    move |s: &mut AppState, _| {
                        let Some(account) = s.active_account().cloned() else {
                            return;
                        };
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        let typed = s.modal_field_1.text.trim().to_string();
                        let name = if typed.is_empty() {
                            fallback_name.clone()
                        } else {
                            typed
                        };
                        let opts = PublishRepoOptions {
                            name,
                            description: s.modal_field_2.text.trim().to_string(),
                            private,
                            org: None,
                        };
                        s.send_bg(BgCommand::PublishRepo {
                            account,
                            repo_path,
                            opts,
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn create_branch(
    s: &AppState,
    t: &GitTheme,
    from_commit: Option<&str>,
    use_default_branch: bool,
) -> El {
    let default_branch = s
        .selected_repo()
        .map(|r| r.default_branch.clone())
        .unwrap_or_else(|| s.store.prefs.default_branch_name.clone());
    let current = s.current_branch_name().to_string();
    let preview = branch_ops::sanitize_branch_name(&s.modal_field_1.text);

    let mut body = dialog_body().child(form_field(
        t,
        "Name",
        theme::input_box(
            t,
            "create-branch-name",
            &s.modal_field_1,
            "branch-name",
            |s: &mut AppState| &mut s.modal_field_1,
        ),
    ));
    if !s.modal_field_1.text.trim().is_empty() {
        body = body.child(
            text(preview.clone())
                .font(FONT_MONO_SM)
                .color(t.text_secondary),
        );
    }
    body = body.child(text("Branch from").font(FONT_UI_SEMIBOLD).color(t.text));
    if let Some(sha) = from_commit {
        body = body.child(
            row()
                .w_full()
                .padding(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(t.box_alt_bg)
                .child(icon(&icons::GIT_COMMIT, 14.0).color(t.text_secondary))
                .child(
                    text(commit_label(s, sha))
                        .font(FONT_UI)
                        .color(t.text)
                        .truncate(),
                ),
        );
    } else {
        body = body
            .child(radio_row(
                t,
                "create-branch-default",
                format!("{default_branch} (default)"),
                None,
                use_default_branch,
                |s: &mut AppState| {
                    s.dialog = Dialog::CreateBranch {
                        from_commit: None,
                        use_default_branch: true,
                    };
                },
            ))
            .child(radio_row(
                t,
                "create-branch-current",
                format!("{current} (current)"),
                None,
                !use_default_branch,
                |s: &mut AppState| {
                    s.dialog = Dialog::CreateBranch {
                        from_commit: None,
                        use_default_branch: false,
                    };
                },
            ));
    }

    let start_point = from_commit.map(str::to_string).or_else(|| {
        let branch = if use_default_branch {
            &default_branch
        } else {
            &current
        };
        let exists = s
            .branches
            .iter()
            .any(|b| b.kind == BranchKind::Local && &b.name == branch);
        (!s.status.is_detached && !s.status.is_unborn && exists).then(|| branch.clone())
    });
    let enabled = !preview.is_empty();

    dialog_card(t, "dialog-create-branch", "Create a branch", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "create-branch-confirm",
                    "Create Branch",
                    enabled,
                    move |s: &mut AppState, _| {
                        let name = branch_ops::sanitize_branch_name(&s.modal_field_1.text);
                        if name.is_empty() {
                            return;
                        }
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        s.send_bg(BgCommand::CreateBranch {
                            repo_path,
                            name,
                            start_point: start_point.clone(),
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn rename_branch(s: &AppState, t: &GitTheme, old_name: &str) -> El {
    let preview = branch_ops::sanitize_branch_name(&s.modal_field_1.text);
    let mut body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Rename this branch in your local repository.",
        ))
        .child(form_field(
            t,
            "Name",
            theme::input_box(
                t,
                "rename-branch-name",
                &s.modal_field_1,
                old_name,
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ));
    if !s.modal_field_1.text.trim().is_empty() && preview != old_name {
        body = body.child(
            text(preview.clone())
                .font(FONT_MONO_SM)
                .color(t.text_secondary),
        );
    }
    let old = old_name.to_string();

    dialog_card(t, "dialog-rename-branch", "Rename branch", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "rename-branch-confirm",
                    "Rename Branch",
                    !preview.is_empty() && preview != old_name,
                    move |s: &mut AppState, _| {
                        let new_name = branch_ops::sanitize_branch_name(&s.modal_field_1.text);
                        if new_name.is_empty() || new_name == old {
                            return;
                        }
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::RenameBranch {
                                repo_path,
                                old_name: old.clone(),
                                new_name,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn delete_branch(t: &GitTheme, branch_name: &str, delete_remote: bool) -> El {
    let subtitle = format!("The branch {branch_name} will be deleted.");
    let remote_toggle = move |s: &mut AppState| {
        if let Dialog::DeleteBranch {
            branch_name,
            delete_remote,
        } = s.dialog.clone()
        {
            s.dialog = Dialog::DeleteBranch {
                branch_name,
                delete_remote: !delete_remote,
            };
        }
    };
    let body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(checkbox_row(
            t,
            "delete-branch-remote",
            "Delete this branch from the remote as well",
            delete_remote,
            remote_toggle,
        ));
    let branch = branch_name.to_string();

    dialog_card(t, "dialog-delete-branch", "Delete branch", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "delete-branch-confirm",
                    "Delete Branch",
                    true,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::DeleteBranch {
                                repo_path,
                                name: branch.clone(),
                                force: true,
                                delete_remote,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn merge_or_rebase(
    s: &AppState,
    t: &GitTheme,
    mode: MergeDialogMode,
    selected_branch: Option<&str>,
) -> El {
    let current = s.current_branch_name().to_string();
    let subtitle = match mode {
        MergeDialogMode::Merge => format!("Merge a branch into {current}."),
        MergeDialogMode::SquashAndMerge => {
            format!("Squash a branch's commits into a single commit on {current}.")
        }
        MergeDialogMode::Rebase => format!("Rebase {current} onto another branch."),
    };
    let title = match mode {
        MergeDialogMode::Merge => format!("Merge into {current}"),
        MergeDialogMode::SquashAndMerge => format!("Squash and merge into {current}"),
        MergeDialogMode::Rebase => format!("Rebase {current}"),
    };
    let mode_tab = |target: MergeDialogMode, label: &str| -> El {
        let active = mode == target;
        let selected = selected_branch.map(str::to_string);
        let key = match target {
            MergeDialogMode::Merge => "merge-mode-merge",
            MergeDialogMode::SquashAndMerge => "merge-mode-squash",
            MergeDialogMode::Rebase => "merge-mode-rebase",
        };
        row()
            .key(key)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(RADIUS_SM)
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
            .on_press(move |s: &mut AppState| {
                s.dialog = Dialog::MergeOrRebase {
                    mode: target,
                    selected_branch: selected.clone(),
                };
            })
            .child(
                text(label)
                    .font(if active {
                        FONT_UI_SEMIBOLD
                    } else {
                        FONT_UI_MEDIUM
                    })
                    .color(t.text),
            )
    };

    let mut list = col()
        .w_full()
        .h(200.0)
        .padding(4.0)
        .gap(1.0)
        .radius(RADIUS_SM)
        .border(1.0, t.border)
        .fill(t.box_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let branches: Vec<&Branch> = s
        .branches
        .iter()
        .filter(|b| b.kind == BranchKind::Local && b.name != current)
        .collect();
    if branches.is_empty() {
        list = list.child(
            text("No other local branches.")
                .font(FONT_UI)
                .color(t.text_muted)
                .padding(8.0),
        );
    }
    for branch in branches {
        let name = branch.name.clone();
        let label = name.clone();
        let on = selected_branch == Some(name.as_str());
        list = list.child(
            row()
                .key(format!("merge-branch-{name}"))
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(if on {
                    t.box_selected_bg
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if on {
                    t.box_selected_bg
                } else {
                    t.box_hover_bg
                })
                .hover_motion(HOVER_IN, HOVER_OUT)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.merge_preview = None;
                    s.dialog = Dialog::MergeOrRebase {
                        mode,
                        selected_branch: Some(name.clone()),
                    };
                    if let Some(repo_path) = s.active_repo_path() {
                        s.send_bg(BgCommand::PreviewMerge {
                            repo_path,
                            source_branch: name.clone(),
                        });
                    }
                })
                .child(if on {
                    icon(&icons::CHECK, 12.0).color(t.accent)
                } else {
                    el().w(12.0).h(12.0)
                })
                .child(
                    text(label)
                        .font(FONT_UI)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }

    let mut body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(
            row()
                .w_fit()
                .padding(2.0)
                .gap(2.0)
                .radius(RADIUS_SM)
                .fill(t.box_alt_bg)
                .child(mode_tab(MergeDialogMode::Merge, "Merge"))
                .child(mode_tab(MergeDialogMode::SquashAndMerge, "Squash"))
                .child(mode_tab(MergeDialogMode::Rebase, "Rebase")),
        )
        .child(list);

    if let (Some(preview), Some(selected)) = (&s.merge_preview, selected_branch)
        && preview.source_branch == selected
    {
        let conflicts = preview.conflicting_files.len();
        let (bg, border, accent, glyph, message) = if conflicts == 0 {
            (
                t.success_bg,
                t.success_border,
                t.success,
                &icons::CHECK,
                if preview.is_already_up_to_date {
                    "Already up to date.".to_string()
                } else {
                    format!(
                        "{} commit{} to merge. No conflicts.",
                        preview.commits_to_merge,
                        if preview.commits_to_merge == 1 {
                            ""
                        } else {
                            "s"
                        }
                    )
                },
            )
        } else {
            (
                t.danger_bg,
                t.danger_border,
                t.danger,
                &icons::ALERT,
                format!(
                    "{} conflict{} with {}.",
                    conflicts,
                    if conflicts == 1 { "" } else { "s" },
                    preview.target_branch
                ),
            )
        };
        let mut banner = col()
            .w_full()
            .padding(10.0)
            .gap(3.0)
            .radius(RADIUS_SM)
            .fill(bg)
            .border(1.0, border)
            .child(
                row()
                    .gap(7.0)
                    .center_y()
                    .child(icon(glyph, 14.0).color(accent))
                    .child(text(message).font(FONT_UI_MEDIUM).color(t.text).wrap()),
            );
        for path in preview.conflicting_files.iter().take(3) {
            banner = banner.child(
                text(path)
                    .font(FONT_MONO_SM)
                    .color(t.text_secondary)
                    .truncate(),
            );
        }
        if conflicts > 3 {
            banner = banner.child(
                text(format!("{} more", conflicts - 3))
                    .font(FONT_SM_NUM)
                    .color(t.text_muted),
            );
        }
        body = body.child(banner);
    }

    let label = match mode {
        MergeDialogMode::Merge => "Merge",
        MergeDialogMode::SquashAndMerge => "Squash and Merge",
        MergeDialogMode::Rebase => "Rebase",
    };
    let selected = selected_branch.map(str::to_string);

    dialog_card(t, "dialog-merge", &title, 520.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "merge-confirm",
                    label,
                    selected.is_some(),
                    move |s: &mut AppState, _| {
                        let Some(branch) = selected.clone() else {
                            return;
                        };
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        match mode {
                            MergeDialogMode::Rebase => s.send_bg(BgCommand::RebaseBranch {
                                repo_path,
                                base_branch: branch,
                            }),
                            _ => s.send_bg(BgCommand::MergeBranch {
                                repo_path,
                                source_branch: branch,
                                squash: mode == MergeDialogMode::SquashAndMerge,
                            }),
                        }
                        s.dialog = Dialog::None;
                        s.merge_preview = None;
                    },
                )),
        )
}

fn merge_conflicts(s: &AppState, t: &GitTheme) -> El {
    let conflicts = operation_conflicts(s);
    let op = s.status.operation.clone();
    let has_op = !matches!(op, RepoOperationState::None);
    let all_resolved = conflicts.iter().all(|f| f.conflict_markers == 0);
    let subtitle = if all_resolved {
        "All conflicts are resolved. Continue the operation.".to_string()
    } else {
        format!(
            "Resolve {} conflicted file{} before continuing.",
            conflicts.len(),
            if conflicts.len() == 1 { "" } else { "s" }
        )
    };

    let mut list = col()
        .w_full()
        .max_h(260.0)
        .padding(4.0)
        .gap(2.0)
        .radius(RADIUS_SM)
        .border(1.0, t.border)
        .fill(t.box_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if conflicts.is_empty() {
        list = list.child(
            row()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .child(icon(&icons::CHECK, 14.0).color(t.success))
                .child(
                    text("No conflicts remaining.")
                        .font(FONT_UI)
                        .color(t.text_secondary),
                ),
        );
    }
    let can_open_editor = s.selected_editor().is_some();
    for conflict in &conflicts {
        let path = conflict.path.clone();
        let ours_path = path.clone();
        let theirs_path = path.clone();
        let editor_path = path.clone();
        list = list.child(
            col()
                .key(format!("conflict-{path}"))
                .w_full()
                .padding(8.0)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::ALERT, 14.0).color(t.status_conflicted))
                        .child(
                            text(path.clone())
                                .font(FONT_UI)
                                .color(t.text)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(if conflict.conflict_markers == 0 {
                            row()
                                .gap(4.0)
                                .center_y()
                                .child(icon(&icons::CHECK, 12.0).color(t.success))
                                .child(text("Resolved").font(FONT_SM_SEMIBOLD).color(t.success))
                        } else {
                            text(format!(
                                "{} marker{}",
                                conflict.conflict_markers,
                                if conflict.conflict_markers == 1 {
                                    ""
                                } else {
                                    "s"
                                }
                            ))
                            .font(FONT_SM_NUM)
                            .color(t.text_muted)
                        }),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .justify_end()
                        .child(theme::secondary_button(
                            t,
                            format!("conflict-open-{path}"),
                            "Open in Editor",
                            can_open_editor,
                            move |s: &mut AppState, _| {
                                if let (Some(editor), Some(repo_path)) =
                                    (s.selected_editor().cloned(), s.active_repo_path())
                                    && let Err(err) = persist::open_in_editor(
                                        &editor,
                                        &repo_path.join(&editor_path),
                                    )
                                {
                                    tracing::warn!(%err, "failed to open editor");
                                }
                            },
                        ))
                        .child(theme::secondary_button(
                            t,
                            format!("conflict-ours-{path}"),
                            "Use Ours",
                            true,
                            move |s: &mut AppState, _| {
                                if let Some(repo_path) = s.active_repo_path() {
                                    s.send_bg(BgCommand::ResolveConflict {
                                        repo_path,
                                        path: ours_path.clone(),
                                        use_theirs: false,
                                    });
                                }
                            },
                        ))
                        .child(theme::secondary_button(
                            t,
                            format!("conflict-theirs-{path}"),
                            "Use Theirs",
                            true,
                            move |s: &mut AppState, _| {
                                if let Some(repo_path) = s.active_repo_path() {
                                    s.send_bg(BgCommand::ResolveConflict {
                                        repo_path,
                                        path: theirs_path.clone(),
                                        use_theirs: true,
                                    });
                                }
                            },
                        )),
                ),
        );
    }

    let continue_op = op.clone();
    let abort_op = op;

    dialog_card(t, "dialog-conflicts", "Resolve conflicts", 560.0)
        .child(
            dialog_body()
                .child(dialog_subtitle(t, subtitle.as_str()))
                .child(list),
        )
        .child(
            dialog_footer(t)
                .child(theme::secondary_button(
                    t,
                    "conflicts-abort",
                    "Abort",
                    has_op,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::AbortOp {
                                repo_path,
                                op: abort_op.clone(),
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                ))
                .child(theme::primary_button(
                    t,
                    "conflicts-continue",
                    "Continue",
                    has_op && all_resolved,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::ContinueOp {
                                repo_path,
                                op: continue_op.clone(),
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn switch_branch_dirty(
    s: &AppState,
    t: &GitTheme,
    target_branch: &str,
    is_remote: bool,
    leave_on_current: bool,
) -> El {
    let current = s.current_branch_name().to_string();
    let target = target_branch.to_string();
    let subtitle = format!("You have changes on {current}. What would you like to do with them?");
    let leave_target = target.clone();
    let bring_target = target.clone();
    let body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(radio_row(
            t,
            "switch-leave",
            format!("Leave my changes on {current}"),
            Some(format!("Your changes will stay on {current}.")),
            leave_on_current,
            move |s: &mut AppState| {
                s.dialog = Dialog::SwitchBranchDirty {
                    target_branch: leave_target.clone(),
                    is_remote,
                    leave_on_current: true,
                };
            },
        ))
        .child(radio_row(
            t,
            "switch-bring",
            format!("Bring my changes to {target}"),
            Some(format!("Your changes will be moved to {target}.")),
            !leave_on_current,
            move |s: &mut AppState| {
                s.dialog = Dialog::SwitchBranchDirty {
                    target_branch: bring_target.clone(),
                    is_remote,
                    leave_on_current: false,
                };
            },
        ));

    dialog_card(t, "dialog-switch-branch", "Switch branch", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "switch-branch-confirm",
                    "Switch Branch",
                    true,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::SwitchBranch {
                                repo_path,
                                name: target.clone(),
                                is_remote,
                                stash_first: leave_on_current,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn squash_commits(s: &AppState, t: &GitTheme, target_sha: &str, source_shas: &[String]) -> El {
    let total = source_shas.len() + 1;
    let subtitle = format!("Squash {total} commits into a single commit.");
    let mut list = col()
        .w_full()
        .gap(2.0)
        .padding(8.0)
        .radius(RADIUS_SM)
        .fill(t.box_alt_bg);
    for sha in std::iter::once(target_sha.to_string()).chain(source_shas.iter().cloned()) {
        list = list.child(
            row()
                .key(format!("squash-{sha}"))
                .w_full()
                .h(22.0)
                .gap(8.0)
                .center_y()
                .child(icon(&icons::GIT_COMMIT, 12.0).color(t.text_secondary))
                .child(
                    text(commit_label(s, &sha))
                        .font(FONT_UI)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    let summary = s.modal_field_1.text.trim().to_string();
    let target = target_sha.to_string();
    let sources = source_shas.to_vec();

    let body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(list)
        .child(form_field(
            t,
            "Summary",
            theme::input_box(
                t,
                "squash-summary",
                &s.modal_field_1,
                "Summary",
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ))
        .child(form_field(
            t,
            "Description",
            theme::textarea_box(
                t,
                "squash-description",
                &s.modal_textarea,
                "Description (optional)",
                64.0,
                |s: &mut AppState| &mut s.modal_textarea,
            ),
        ));

    dialog_card(t, "dialog-squash", "Squash commits", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "squash-confirm",
                    "Squash Commits",
                    !summary.is_empty(),
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        s.send_bg(BgCommand::SquashCommits {
                            repo_path,
                            target_sha: target.clone(),
                            source_shas: sources.clone(),
                            summary: s.modal_field_1.text.trim().to_string(),
                            description: s.modal_textarea.text.trim().to_string(),
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn cherry_pick(s: &AppState, t: &GitTheme, shas: &[String], target_branch: Option<&str>) -> El {
    let current = s.current_branch_name().to_string();
    let selected = target_branch
        .map(str::to_string)
        .unwrap_or_else(|| current.clone());
    let mut commits = col()
        .w_full()
        .max_h(150.0)
        .gap(2.0)
        .padding(8.0)
        .radius(RADIUS_SM)
        .fill(t.box_alt_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for sha in shas {
        commits = commits.child(
            row()
                .key(format!("cherry-{sha}"))
                .w_full()
                .h(22.0)
                .gap(8.0)
                .center_y()
                .child(icon(&icons::GIT_COMMIT, 12.0).color(t.text_secondary))
                .child(
                    text(commit_label(s, sha))
                        .font(FONT_UI)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }

    let mut branches = col()
        .w_full()
        .max_h(160.0)
        .padding(4.0)
        .gap(1.0)
        .radius(RADIUS_SM)
        .border(1.0, t.border)
        .fill(t.box_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for branch in s.branches.iter().filter(|b| b.kind == BranchKind::Local) {
        let name = branch.name.clone();
        let label = name.clone();
        let on = name == selected;
        let branch_shas = shas.to_vec();
        branches = branches.child(
            row()
                .key(format!("cherry-target-{name}"))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(if on {
                    t.box_selected_bg
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if on {
                    t.box_selected_bg
                } else {
                    t.box_hover_bg
                })
                .hover_motion(HOVER_IN, HOVER_OUT)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.dialog = Dialog::CherryPick {
                        shas: branch_shas.clone(),
                        target_branch: Some(name.clone()),
                    };
                })
                .child(if on {
                    icon(&icons::CHECK, 12.0).color(t.accent)
                } else {
                    el().w(12.0).h(12.0)
                })
                .child(
                    text(label)
                        .font(FONT_UI)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }

    let title = if shas.len() == 1 {
        "Cherry-pick commit".to_string()
    } else {
        format!("Cherry-pick {} commits", shas.len())
    };
    let body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Choose the branch to cherry-pick these changes onto.",
        ))
        .child(commits)
        .child(text("Target branch").font(FONT_UI_SEMIBOLD).color(t.text))
        .child(branches);
    let target = selected.clone();
    let pick_shas = shas.to_vec();

    dialog_card(t, "dialog-cherry-pick", &title, 520.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "cherry-confirm",
                    "Cherry-Pick",
                    true,
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        s.send_bg(BgCommand::CherryPick {
                            repo_path,
                            target_branch: target.clone(),
                            shas: pick_shas.clone(),
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn create_worktree(
    s: &AppState,
    t: &GitTheme,
    repo_id: Option<&RepoId>,
    create_new_branch: bool,
) -> El {
    let repo = repo_id
        .and_then(|id| s.store.repositories.iter().find(|r| &r.id == id))
        .or_else(|| s.selected_repo());
    let repo_name = repo.map(|r| r.name.clone()).unwrap_or_default();
    let repo_path = repo.map(|r| r.path.clone());
    let selected_repo = match repo_id {
        Some(id) => s.store.selected_repo_id.as_ref() == Some(id),
        None => true,
    };
    let current = s.current_branch_name().to_string();
    let new_toggle = move |s: &mut AppState| {
        if let Dialog::CreateWorktree {
            repo_id,
            create_new_branch,
        } = s.dialog.clone()
        {
            s.dialog = Dialog::CreateWorktree {
                repo_id,
                create_new_branch: !create_new_branch,
            };
        }
    };

    let folder = if create_new_branch {
        branch_ops::sanitize_branch_name(&s.modal_field_1.text)
    } else {
        s.modal_field_1.text.trim().to_string()
    };
    let path_placeholder = repo_path
        .as_ref()
        .and_then(|p| {
            p.parent()
                .map(|parent| parent.join(format!("{repo_name}-{folder}")))
        })
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let branch_name = if create_new_branch {
        s.modal_field_1.text.trim().to_string()
    } else {
        s.modal_field_2.text.trim().to_string()
    };

    let mut body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Check out a branch in a separate directory.",
        ))
        .child(checkbox_row(
            t,
            "worktree-new-branch",
            "Create a new branch",
            create_new_branch,
            new_toggle,
        ));
    if create_new_branch {
        body = body
            .child(form_field(
                t,
                "Branch name",
                theme::input_box(
                    t,
                    "worktree-branch",
                    &s.modal_field_1,
                    "branch-name",
                    |s: &mut AppState| &mut s.modal_field_1,
                ),
            ))
            .child(form_field(
                t,
                "Start point",
                theme::input_box(
                    t,
                    "worktree-start",
                    &s.modal_field_2,
                    if selected_repo { current.as_str() } else { "" },
                    |s: &mut AppState| &mut s.modal_field_2,
                ),
            ));
    } else {
        body = body.child(form_field(
            t,
            "Branch",
            theme::input_box(
                t,
                "worktree-branch",
                &s.modal_field_2,
                "branch",
                |s: &mut AppState| &mut s.modal_field_2,
            ),
        ));
    }
    body = body.child(form_field(
        t,
        "Local path",
        theme::input_box(
            t,
            "worktree-path",
            &s.modal_field_3,
            path_placeholder,
            |s: &mut AppState| &mut s.modal_field_3,
        ),
    ));

    dialog_card(t, "dialog-create-worktree", "Create worktree", 520.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "worktree-confirm",
                    "Create Worktree",
                    !branch_name.is_empty(),
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = repo_path.clone() else {
                            return;
                        };
                        let branch = if create_new_branch {
                            s.modal_field_1.text.trim().to_string()
                        } else {
                            s.modal_field_2.text.trim().to_string()
                        };
                        if branch.is_empty() {
                            return;
                        }
                        let folder = if create_new_branch {
                            branch_ops::sanitize_branch_name(&branch)
                        } else {
                            let folder = s.modal_field_1.text.trim().to_string();
                            if folder.is_empty() {
                                branch_ops::sanitize_branch_name(&branch)
                            } else {
                                folder
                            }
                        };
                        let explicit = s.modal_field_3.text.trim().to_string();
                        let target_path = if explicit.is_empty() {
                            let parent = repo_path
                                .parent()
                                .map(|p| p.to_path_buf())
                                .unwrap_or_else(|| repo_path.clone());
                            parent.join(format!("{repo_name}-{folder}"))
                        } else {
                            PathBuf::from(explicit)
                        };
                        let start_point = if create_new_branch {
                            let typed = s.modal_field_2.text.trim().to_string();
                            if !typed.is_empty() {
                                Some(typed)
                            } else if selected_repo {
                                s.status.current_branch.clone()
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        s.send_bg(BgCommand::CreateWorktree {
                            repo_path,
                            target_path,
                            branch_name: branch,
                            create_new_branch,
                            start_point,
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn rename_worktree(s: &AppState, t: &GitTheme, old_path: &Path, old_name: &str) -> El {
    let name = s.modal_field_1.text.trim().to_string();
    let path_label = old_path.to_string_lossy().to_string();
    let body = dialog_body()
        .child(dialog_subtitle(t, path_label.as_str()))
        .child(form_field(
            t,
            "Name",
            theme::input_box(
                t,
                "rename-worktree-name",
                &s.modal_field_1,
                old_name,
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ));
    let path = old_path.to_path_buf();

    dialog_card(t, "dialog-rename-worktree", "Rename worktree", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "rename-worktree-confirm",
                    "Rename Worktree",
                    !name.is_empty() && name != old_name,
                    move |s: &mut AppState, _| {
                        let new_name = s.modal_field_1.text.trim().to_string();
                        if new_name.is_empty() {
                            return;
                        }
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::RenameWorktree {
                                repo_path,
                                old_path: path.clone(),
                                new_name,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn delete_worktree(t: &GitTheme, path: &Path, name: &str, force: bool) -> El {
    let subtitle = format!("The worktree {name} will be removed from disk.");
    let force_toggle = move |s: &mut AppState| {
        if let Dialog::DeleteWorktree { path, name, force } = s.dialog.clone() {
            s.dialog = Dialog::DeleteWorktree {
                path,
                name,
                force: !force,
            };
        }
    };
    let body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(hint_text(t, "The branch itself is not deleted."))
        .child(checkbox_row(
            t,
            "delete-worktree-force",
            "Force delete worktree",
            force,
            force_toggle,
        ));
    let path = path.to_path_buf();

    dialog_card(t, "dialog-delete-worktree", "Delete worktree", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "delete-worktree-confirm",
                    "Delete Worktree",
                    true,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::DeleteWorktree {
                                repo_path,
                                path: path.clone(),
                                force,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn create_tag(s: &AppState, t: &GitTheme, target_sha: &str) -> El {
    let name = s.modal_field_1.text.trim().to_string();
    let body = dialog_body()
        .child(dialog_subtitle(t, "Create a tag on this commit."))
        .child(
            row()
                .w_full()
                .padding(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(t.box_alt_bg)
                .child(icon(&icons::TAG, 14.0).color(t.text_secondary))
                .child(
                    text(commit_label(s, target_sha))
                        .font(FONT_UI)
                        .color(t.text)
                        .truncate(),
                ),
        )
        .child(form_field(
            t,
            "Name",
            theme::input_box(
                t,
                "tag-name",
                &s.modal_field_1,
                "v1.0.0",
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ))
        .child(form_field(
            t,
            "Description",
            theme::textarea_box(
                t,
                "tag-message",
                &s.modal_field_2,
                "Description (optional)",
                64.0,
                |s: &mut AppState| &mut s.modal_field_2,
            ),
        ));
    let target = target_sha.to_string();

    dialog_card(t, "dialog-create-tag", "Create tag", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "tag-confirm",
                    "Create Tag",
                    !name.is_empty(),
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        let message = s.modal_field_2.text.trim().to_string();
                        s.send_bg(BgCommand::CreateTag {
                            repo_path,
                            name: s.modal_field_1.text.trim().to_string(),
                            target_sha: target.clone(),
                            message: if message.is_empty() {
                                None
                            } else {
                                Some(message)
                            },
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn discard_changes(s: &AppState, t: &GitTheme, paths: &[String], discard_all: bool) -> El {
    let count = if discard_all {
        s.status.files.len()
    } else {
        paths.len()
    };
    let subtitle = if discard_all {
        "Discard all changes in this repository?".to_string()
    } else {
        format!(
            "Discard changes to {count} file{}?",
            if count == 1 { "" } else { "s" }
        )
    };
    let mut body = dialog_body().child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(
                row()
                    .size(32.0, 32.0)
                    .center()
                    .radius(RADIUS)
                    .fill(t.danger_bg)
                    .child(icon(&icons::TRASH, 16.0).color(t.danger)),
            )
            .child(dialog_subtitle(t, subtitle.as_str()).grow(1.0).min_w(0.0)),
    );
    if !discard_all && !paths.is_empty() {
        let mut list = col()
            .w_full()
            .max_h(160.0)
            .padding(8.0)
            .gap(2.0)
            .radius(RADIUS_SM)
            .fill(t.box_alt_bg)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        for path in paths {
            list = list.child(
                text(path)
                    .key(format!("discard-{path}"))
                    .font(FONT_MONO_SM)
                    .color(t.text_secondary)
                    .truncate(),
            );
        }
        body = body.child(list);
    }
    body = body.child(
        text("This cannot be undone.")
            .font(FONT_UI_MEDIUM)
            .color(t.danger),
    );
    let label = if discard_all {
        "Discard All Changes"
    } else {
        "Discard Changes"
    };
    let target_paths = paths.to_vec();

    dialog_card(t, "dialog-discard", "Discard changes", 480.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "discard-confirm",
                    label,
                    true,
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        if discard_all {
                            s.send_bg(BgCommand::DiscardAll { repo_path });
                        } else {
                            let files: Vec<FileChange> = s
                                .status
                                .files
                                .iter()
                                .filter(|f| target_paths.contains(&f.path))
                                .cloned()
                                .collect();
                            s.send_bg(BgCommand::DiscardFiles {
                                repo_path,
                                files,
                                permanently: false,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn confirm_remove_repo(t: &GitTheme, repo_id: &RepoId, name: &str) -> El {
    let subtitle = format!("Remove the repository {name} from Graft?");
    let body = dialog_body()
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(
                    row()
                        .size(32.0, 32.0)
                        .center()
                        .radius(RADIUS)
                        .fill(t.danger_bg)
                        .child(icon(&icons::TRASH, 16.0).color(t.danger)),
                )
                .child(dialog_subtitle(t, subtitle.as_str()).grow(1.0).min_w(0.0)),
        )
        .child(hint_text(
            t,
            "The repository's files stay on your disk, and you can add it again at any time.",
        ));
    let id = repo_id.clone();

    dialog_card(t, "dialog-remove-repo", "Remove repository", 480.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "remove-repo-confirm",
                    "Remove Repository",
                    true,
                    move |s: &mut AppState, _| {
                        s.store.repositories.retain(|r| r.id != id);
                        if s.store.selected_repo_id.as_ref() == Some(&id) {
                            s.store.selected_repo_id =
                                s.store.repositories.first().map(|r| r.id.clone());
                            s.active_worktree_path = None;
                            s.reset_repo_scoped_state();
                        }
                        s.save_prefs();
                        s.request_refresh();
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn confirm_discard_stash(t: &GitTheme, index: usize, branch: &str) -> El {
    let subtitle = format!("Discard the stashed changes on {branch}?");
    let body = dialog_body()
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(
                    row()
                        .size(32.0, 32.0)
                        .center()
                        .radius(RADIUS)
                        .fill(t.danger_bg)
                        .child(icon(&icons::TRASH, 16.0).color(t.danger)),
                )
                .child(dialog_subtitle(t, subtitle.as_str()).grow(1.0).min_w(0.0)),
        )
        .child(
            text("This cannot be undone.")
                .font(FONT_UI_MEDIUM)
                .color(t.danger),
        );

    dialog_card(t, "dialog-discard-stash", "Discard stash", 480.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "discard-stash-confirm",
                    "Discard Stash",
                    true,
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        s.stash_in_flight = true;
                        s.send_bg(BgCommand::DropStash { repo_path, index });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn force_push_confirm(t: &GitTheme, branch: &str) -> El {
    let subtitle = format!("Force push {branch} to origin?");
    let body = dialog_body()
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(
            row()
                .w_full()
                .padding(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS_SM)
                .fill(t.box_alt_bg)
                .child(icon(&icons::ARROW_UP, 14.0).color(t.text_secondary))
                .child(text(branch).font(FONT_MONO_SM).color(t.text).truncate()),
        )
        .child(hint_text(
            t,
            "This will overwrite the remote branch with your local branch.",
        ));
    let branch = branch.to_string();

    dialog_card(t, "dialog-force-push", "Force push", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "force-push-confirm",
                    "Force Push",
                    true,
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        s.send_bg(BgCommand::Push {
                            repo_path,
                            branch: branch.clone(),
                            set_upstream: false,
                            force_with_lease: true,
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn reset_confirm(
    s: &AppState,
    t: &GitTheme,
    sha: &str,
    short_sha: &str,
    summary: &str,
    mode: ResetMode,
) -> El {
    let current = s.current_branch_name().to_string();
    let subtitle = format!("Reset {current} to {short_sha}.");
    let mode_row = |target: ResetMode, label: &str, hint: &str| -> El {
        let key = match target {
            ResetMode::Soft => "reset-soft",
            ResetMode::Mixed => "reset-mixed",
            ResetMode::Hard => "reset-hard",
        };
        radio_row(
            t,
            key,
            label.to_string(),
            Some(hint.to_string()),
            mode == target,
            move |s: &mut AppState| {
                if let Dialog::ResetConfirm {
                    sha,
                    short_sha,
                    summary,
                    ..
                } = s.dialog.clone()
                {
                    s.dialog = Dialog::ResetConfirm {
                        sha,
                        short_sha,
                        summary,
                        mode: target,
                    };
                }
            },
        )
    };

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(dialog_subtitle(t, subtitle.as_str()))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::GIT_COMMIT, 14.0).color(t.danger))
                .child(text(short_sha).font(FONT_MONO_SM).color(t.text_secondary))
                .child(
                    text(summary)
                        .font(FONT_UI)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(mode_row(
            ResetMode::Soft,
            "Soft",
            "Keep the changes staged in the index.",
        ))
        .child(mode_row(
            ResetMode::Mixed,
            "Mixed",
            "Keep the changes in the working directory, unstaged.",
        ))
        .child(mode_row(
            ResetMode::Hard,
            "Hard",
            "Discard all changes and reset the working directory.",
        ));
    let target_sha = sha.to_string();

    dialog_card(t, "dialog-reset", "Reset to commit", 500.0)
        .fill(t.danger_bg)
        .border(1.0, t.danger_border)
        .child(body)
        .child(
            row()
                .w_full()
                .h(52.0)
                .px(20.0)
                .gap(8.0)
                .center_y()
                .justify_end()
                .border_sides([1.0, 0.0, 0.0, 0.0], t.danger_border)
                .child(cancel_button(t))
                .child(theme::danger_button(
                    t,
                    "reset-confirm",
                    "Reset",
                    true,
                    move |s: &mut AppState, _| {
                        if let Some(repo_path) = s.active_repo_path() {
                            s.send_bg(BgCommand::ResetToCommit {
                                repo_path,
                                sha: target_sha.clone(),
                                mode,
                            });
                        }
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn repo_alias(s: &AppState, t: &GitTheme, repo_id: &RepoId) -> El {
    let current = s
        .store
        .repositories
        .iter()
        .find(|r| &r.id == repo_id)
        .map(|r| r.display_name().to_string())
        .unwrap_or_default();
    let body = dialog_body()
        .child(dialog_subtitle(
            t,
            "Change how this repository is named in the repository list.",
        ))
        .child(form_field(
            t,
            "Alias",
            theme::input_box(
                t,
                "repo-alias",
                &s.modal_field_1,
                current,
                |s: &mut AppState| &mut s.modal_field_1,
            ),
        ));
    let id = repo_id.clone();

    dialog_card(t, "dialog-repo-alias", "Repository alias", 500.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "repo-alias-confirm",
                    "Save Alias",
                    true,
                    move |s: &mut AppState, _| {
                        let alias = s.modal_field_1.text.trim().to_string();
                        if let Some(repo) = s.store.repositories.iter_mut().find(|r| r.id == id) {
                            repo.alias = if alias.is_empty() { None } else { Some(alias) };
                        }
                        s.save_prefs();
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn repository_settings(s: &AppState, t: &GitTheme, tab: RepoSettingsTab) -> El {
    let repo = s.selected_repo();
    let repo_name = repo
        .map(|r| r.display_name().to_string())
        .unwrap_or_default();
    let remote_url = repo.and_then(|r| r.remote_url.clone()).unwrap_or_default();
    let is_fork = repo.map(|r| r.is_fork).unwrap_or(false);
    let fork_behavior = repo.map(|r| r.fork_behavior).unwrap_or_default();
    let fork_repo_id = repo.map(|r| r.id.clone());

    let nav = |target: RepoSettingsTab, label: &str| -> El {
        let key = match target {
            RepoSettingsTab::Remote => "repo-settings-remote",
            RepoSettingsTab::IgnoredFiles => "repo-settings-ignored",
            RepoSettingsTab::GitConfig => "repo-settings-git-config",
            RepoSettingsTab::ForkBehavior => "repo-settings-fork",
        };
        let glyph = match target {
            RepoSettingsTab::Remote => &icons::LINK_EXTERNAL,
            RepoSettingsTab::IgnoredFiles => &icons::FILE,
            RepoSettingsTab::GitConfig => &icons::GIT_COMMIT,
            RepoSettingsTab::ForkBehavior => &icons::REPO_FORKED,
        };
        nav_item(
            t,
            key,
            label,
            glyph,
            tab == target,
            move |s: &mut AppState| {
                s.dialog = Dialog::RepositorySettings { tab: target };
            },
        )
    };

    let name_placeholder = if s.repo_user_name_cache.is_empty() {
        s.store.prefs.git_user_name.clone()
    } else {
        s.repo_user_name_cache.clone()
    };
    let email_placeholder = if s.repo_user_email_cache.is_empty() {
        s.store.prefs.git_user_email.clone()
    } else {
        s.repo_user_email_cache.clone()
    };

    let content = match tab {
        RepoSettingsTab::Remote => col()
            .w_full()
            .gap(12.0)
            .child(
                text("Primary remote repository (origin)")
                    .font(FONT_UI_SEMIBOLD)
                    .color(t.text),
            )
            .child(theme::input_box(
                t,
                "repo-remote-url",
                &s.modal_field_1,
                remote_url.as_str(),
                |s: &mut AppState| &mut s.modal_field_1,
            ))
            .child(hint_text(
                t,
                "The URL used to fetch and push changes for this repository.",
            )),
        RepoSettingsTab::IgnoredFiles => col()
            .w_full()
            .gap(12.0)
            .child(text("Ignored files").font(FONT_UI_SEMIBOLD).color(t.text))
            .child(hint_text(
                t,
                "Changes to these files will be ignored by Git.",
            ))
            .child(theme::textarea_box(
                t,
                "repo-gitignore",
                &s.modal_textarea,
                s.repo_gitignore_cache.as_str(),
                180.0,
                |s: &mut AppState| &mut s.modal_textarea,
            )),
        RepoSettingsTab::GitConfig => col()
            .w_full()
            .gap(12.0)
            .child(text("Git config").font(FONT_UI_SEMIBOLD).color(t.text))
            .child(form_field(
                t,
                "Name",
                theme::input_box(
                    t,
                    "repo-git-name",
                    &s.modal_field_2,
                    name_placeholder.clone(),
                    |s: &mut AppState| &mut s.modal_field_2,
                ),
            ))
            .child(form_field(
                t,
                "Email",
                theme::input_box(
                    t,
                    "repo-git-email",
                    &s.modal_field_3,
                    email_placeholder.clone(),
                    |s: &mut AppState| &mut s.modal_field_3,
                ),
            )),
        RepoSettingsTab::ForkBehavior => {
            let contribute_id = fork_repo_id.clone();
            let own_id = fork_repo_id;
            let mut column = col()
                .w_full()
                .gap(8.0)
                .child(text("Fork behavior").font(FONT_UI_SEMIBOLD).color(t.text))
                .child(hint_text(
                    t,
                    "Choose how you want to contribute to this repository.",
                ))
                .child(radio_row(
                    t,
                    "fork-contribute",
                    "Contribute to parent repository".to_string(),
                    Some("Your changes are pushed to the parent repository.".to_string()),
                    fork_behavior == ForkBehavior::ContributeToParent,
                    move |s: &mut AppState| {
                        if let Some(id) = &contribute_id
                            && let Some(repo) =
                                s.store.repositories.iter_mut().find(|r| &r.id == id)
                        {
                            repo.fork_behavior = ForkBehavior::ContributeToParent;
                        }
                        s.save_prefs();
                    },
                ))
                .child(radio_row(
                    t,
                    "fork-own",
                    "For my own purposes".to_string(),
                    Some("Your changes are pushed to your fork.".to_string()),
                    fork_behavior == ForkBehavior::ForMyOwnPurposes,
                    move |s: &mut AppState| {
                        if let Some(id) = &own_id
                            && let Some(repo) =
                                s.store.repositories.iter_mut().find(|r| &r.id == id)
                        {
                            repo.fork_behavior = ForkBehavior::ForMyOwnPurposes;
                        }
                        s.save_prefs();
                    },
                ));
            if !is_fork {
                column = column.child(hint_text(t, "This repository is not a fork."));
            }
            column
        }
    };

    let fallback_remote = remote_url;
    let fallback_gitignore = s.repo_gitignore_cache.clone();
    let fallback_name = name_placeholder;
    let fallback_email = email_placeholder;

    dialog_card(t, "dialog-repo-settings", "Repository settings", 580.0)
        .child(
            dialog_body()
                .child(dialog_subtitle(t, repo_name.as_str()))
                .child(
                    row()
                        .w_full()
                        .h(340.0)
                        .gap(16.0)
                        .child(
                            col()
                                .w(140.0)
                                .shrink()
                                .gap(2.0)
                                .child(nav(RepoSettingsTab::Remote, "Remote"))
                                .child(nav(RepoSettingsTab::IgnoredFiles, "Ignored Files"))
                                .child(nav(RepoSettingsTab::GitConfig, "Git Config"))
                                .child(nav(RepoSettingsTab::ForkBehavior, "Fork Behavior")),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .h_full()
                                .scroll(ScrollSpec {
                                    stick_bottom: false,
                                })
                                .child(content),
                        ),
                ),
        )
        .child(
            dialog_footer(t)
                .child(cancel_button(t))
                .child(theme::primary_button(
                    t,
                    "repo-settings-save",
                    "Save",
                    true,
                    move |s: &mut AppState, _| {
                        let Some(repo_path) = s.active_repo_path() else {
                            return;
                        };
                        let typed_remote = s.modal_field_1.text.trim().to_string();
                        let remote_url = if typed_remote.is_empty() {
                            fallback_remote.clone()
                        } else {
                            typed_remote
                        };
                        let typed_name = s.modal_field_2.text.trim().to_string();
                        let user_name = if typed_name.is_empty() {
                            fallback_name.clone()
                        } else {
                            typed_name
                        };
                        let typed_email = s.modal_field_3.text.trim().to_string();
                        let user_email = if typed_email.is_empty() {
                            fallback_email.clone()
                        } else {
                            typed_email
                        };
                        let typed_gitignore = s.modal_textarea.text.clone();
                        let gitignore = if typed_gitignore.is_empty() {
                            fallback_gitignore.clone()
                        } else {
                            typed_gitignore
                        };
                        s.send_bg(BgCommand::SaveRepoSettings {
                            repo_path,
                            remote_url,
                            gitignore,
                            user_name,
                            user_email,
                        });
                        s.dialog = Dialog::None;
                    },
                )),
        )
}

fn preferences(s: &AppState, t: &GitTheme, tab: SettingsTab) -> El {
    let nav = |target: SettingsTab, label: &str, glyph: &'static Icon| -> El {
        let key = match target {
            SettingsTab::Accounts => "prefs-accounts",
            SettingsTab::Integrations => "prefs-integrations",
            SettingsTab::Git => "prefs-git",
            SettingsTab::Appearance => "prefs-appearance",
            SettingsTab::Prompts => "prefs-prompts",
            SettingsTab::Advanced => "prefs-advanced",
        };
        nav_item(
            t,
            key,
            label,
            glyph,
            tab == target,
            move |s: &mut AppState| {
                s.dialog = Dialog::Preferences { tab: target };
            },
        )
    };

    let content = match tab {
        SettingsTab::Accounts => {
            let mut column = col()
                .w_full()
                .gap(10.0)
                .child(section_title(t, "Signed in"));
            if s.store.accounts.is_empty() {
                column = column.child(hint_text(t, "No GitHub accounts are signed in yet."));
            }
            for account in &s.store.accounts {
                column = column.child(account_card(t, account));
            }
            let token_ready = !s.modal_textarea.text.trim().is_empty();
            column
                .child(h_divider_keyed(t, "prefs-accounts-divider"))
                .child(section_title(t, "Add an account"))
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(theme::secondary_button(
                            t,
                            "prefs-import-gh",
                            "Import from gh CLI",
                            true,
                            |s: &mut AppState, _| {
                                s.send_bg(BgCommand::DiscoverGitHubAccount);
                                s.push_toast("Looking for a GitHub CLI login…", false);
                            },
                        ))
                        .child(
                            hint_text(t, "Uses the token gh auth login stored for github.com.")
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                )
                .child(form_field(
                    t,
                    "Server",
                    theme::input_box(
                        t,
                        "prefs-auth-endpoint",
                        &s.modal_field_3,
                        GITHUB_API,
                        |s: &mut AppState| &mut s.modal_field_3,
                    ),
                ))
                .child(form_field(
                    t,
                    "Personal access token",
                    secret_box(
                        t,
                        "prefs-auth-token",
                        &s.modal_textarea,
                        "ghp_…",
                        |s: &mut AppState| &mut s.modal_textarea,
                    ),
                ))
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            hint_text(
                                t,
                                "Needs the repo, read:org and workflow scopes. For GitHub \
                                 Enterprise, enter your server's API address.",
                            )
                            .grow(1.0)
                            .min_w(0.0),
                        )
                        .child(theme::primary_button(
                            t,
                            "prefs-sign-in-token",
                            "Sign in with Token",
                            token_ready,
                            |s: &mut AppState, _| {
                                let token = s.modal_textarea.text.trim().to_string();
                                if token.is_empty() {
                                    return;
                                }
                                let typed = s.modal_field_3.text.trim();
                                let endpoint = if typed.is_empty() {
                                    GITHUB_API.to_string()
                                } else {
                                    typed.trim_end_matches('/').to_string()
                                };
                                let is_enterprise = endpoint != GITHUB_API;
                                s.send_bg(BgCommand::AuthenticateAccount {
                                    endpoint,
                                    token,
                                    is_enterprise,
                                });
                                s.modal_textarea.clear();
                                s.push_toast("Signing in…", false);
                            },
                        )),
                )
        }
        SettingsTab::Integrations => {
            let mut column = col()
                .w_full()
                .gap(6.0)
                .child(text("External editor").font(FONT_UI_SEMIBOLD).color(t.text));
            if s.editors.is_empty() {
                column = column.child(hint_text(t, "No editors found."));
            }
            for editor in &s.editors {
                let id = editor.id.clone();
                let selected = s.store.prefs.selected_editor_id == editor.id;
                column = column.child(radio_row(
                    t,
                    &format!("editor-{id}"),
                    editor.name.clone(),
                    None,
                    selected,
                    move |s: &mut AppState| {
                        s.store.prefs.selected_editor_id = id.clone();
                        s.save_prefs();
                    },
                ));
            }
            column = column
                .child(h_divider_keyed(t, "prefs-editor-divider"))
                .child(text("Shell").font(FONT_UI_SEMIBOLD).color(t.text));
            if s.shells.is_empty() {
                column = column.child(hint_text(t, "No shells found."));
            }
            for shell in &s.shells {
                let id = shell.id.clone();
                let selected = s.store.prefs.selected_shell_id == shell.id;
                column = column.child(radio_row(
                    t,
                    &format!("shell-{id}"),
                    shell.name.clone(),
                    None,
                    selected,
                    move |s: &mut AppState| {
                        s.store.prefs.selected_shell_id = id.clone();
                        s.save_prefs();
                    },
                ));
            }
            column
        }
        SettingsTab::Git => {
            let default_branch = s.store.prefs.default_branch_name.clone();
            col()
                .w_full()
                .gap(12.0)
                .child(text("Git").font(FONT_UI_SEMIBOLD).color(t.text))
                .child(form_field(
                    t,
                    "Name",
                    theme::input_box(
                        t,
                        "prefs-git-name",
                        &s.modal_field_1,
                        s.store.prefs.git_user_name.as_str(),
                        |s: &mut AppState| &mut s.modal_field_1,
                    ),
                ))
                .child(form_field(
                    t,
                    "Email",
                    theme::input_box(
                        t,
                        "prefs-git-email",
                        &s.modal_field_2,
                        s.store.prefs.git_user_email.as_str(),
                        |s: &mut AppState| &mut s.modal_field_2,
                    ),
                ))
                .child(hint_text(
                    t,
                    format!("New repositories use {default_branch} as the default branch."),
                ))
        }
        SettingsTab::Appearance => {
            let current = s.store.prefs.theme;
            col()
                .w_full()
                .gap(12.0)
                .child(section_title(t, "Theme"))
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(theme_card(t, "Dark", ThemePreference::Dark, current))
                        .child(theme_card(t, "Light", ThemePreference::Light, current))
                        .child(theme_card(t, "System", ThemePreference::System, current)),
                )
                .child(hint_text(
                    t,
                    "System follows your computer's appearance and switches with it.",
                ))
        }
        SettingsTab::Prompts => col()
            .w_full()
            .gap(8.0)
            .child(text("Prompts").font(FONT_UI_SEMIBOLD).color(t.text))
            .child(checkbox_row(
                t,
                "prefs-confirm-discard",
                "Show confirmation when discarding changes",
                s.store.prefs.confirm_discard_changes,
                |s: &mut AppState| {
                    s.store.prefs.confirm_discard_changes = !s.store.prefs.confirm_discard_changes;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-discard-permanently",
                "Show confirmation when discarding changes permanently",
                s.store.prefs.confirm_discard_changes_permanently,
                |s: &mut AppState| {
                    s.store.prefs.confirm_discard_changes_permanently =
                        !s.store.prefs.confirm_discard_changes_permanently;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-force-push",
                "Show confirmation when force pushing",
                s.store.prefs.confirm_force_push,
                |s: &mut AppState| {
                    s.store.prefs.confirm_force_push = !s.store.prefs.confirm_force_push;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-branch-delete",
                "Show confirmation when deleting a branch",
                s.store.prefs.confirm_branch_delete,
                |s: &mut AppState| {
                    s.store.prefs.confirm_branch_delete = !s.store.prefs.confirm_branch_delete;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-repo-removal",
                "Show confirmation when removing a repository",
                s.store.prefs.confirm_repo_removal,
                |s: &mut AppState| {
                    s.store.prefs.confirm_repo_removal = !s.store.prefs.confirm_repo_removal;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-undo",
                "Show confirmation when undoing a commit",
                s.store.prefs.confirm_undo_commit,
                |s: &mut AppState| {
                    s.store.prefs.confirm_undo_commit = !s.store.prefs.confirm_undo_commit;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-confirm-stash-overwrite",
                "Show confirmation when overwriting a stash",
                s.store.prefs.confirm_stash_overwrite,
                |s: &mut AppState| {
                    s.store.prefs.confirm_stash_overwrite = !s.store.prefs.confirm_stash_overwrite;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-background-fetch",
                "Fetch changes in the background",
                s.store.prefs.background_fetch_enabled,
                |s: &mut AppState| {
                    s.store.prefs.background_fetch_enabled =
                        !s.store.prefs.background_fetch_enabled;
                    s.save_prefs();
                },
            )),
        SettingsTab::Advanced => col()
            .w_full()
            .gap(8.0)
            .child(text("Advanced").font(FONT_UI_SEMIBOLD).color(t.text))
            .child(checkbox_row(
                t,
                "prefs-diff-checkmarks",
                "Show diff check marks",
                s.store.prefs.show_diff_checkmarks,
                |s: &mut AppState| {
                    s.store.prefs.show_diff_checkmarks = !s.store.prefs.show_diff_checkmarks;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-absolute-dates",
                "Prefer absolute dates",
                s.store.prefs.prefer_absolute_dates,
                |s: &mut AppState| {
                    s.store.prefs.prefer_absolute_dates = !s.store.prefs.prefer_absolute_dates;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-hide-whitespace",
                "Hide whitespace changes in diffs",
                s.store.prefs.hide_whitespace_changes,
                |s: &mut AppState| {
                    s.store.prefs.hide_whitespace_changes = !s.store.prefs.hide_whitespace_changes;
                    s.save_prefs();
                },
            ))
            .child(checkbox_row(
                t,
                "prefs-hide-whitespace-history",
                "Hide whitespace changes in history",
                s.store.prefs.hide_whitespace_history,
                |s: &mut AppState| {
                    s.store.prefs.hide_whitespace_history = !s.store.prefs.hide_whitespace_history;
                    s.save_prefs();
                },
            )),
    };

    let about = text("About Graft")
        .font(FONT_UI_MEDIUM)
        .color(t.link)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState| s.dialog = Dialog::About);
    let footer = dialog_footer(t).child(about).child(el().grow(1.0));
    let footer = if tab == SettingsTab::Git {
        footer.child(cancel_button(t)).child(theme::primary_button(
            t,
            "prefs-save",
            "Save",
            true,
            |s: &mut AppState, _| {
                let name = s.modal_field_1.text.trim().to_string();
                let email = s.modal_field_2.text.trim().to_string();
                if !name.is_empty() {
                    s.store.prefs.git_user_name = name;
                }
                if !email.is_empty() {
                    s.store.prefs.git_user_email = email;
                }
                s.save_prefs();
                s.dialog = Dialog::None;
            },
        ))
    } else {
        footer.child(close_button(t))
    };

    dialog_card(t, "dialog-preferences", "Preferences", 640.0)
        .child(
            row()
                .w_full()
                .h(420.0)
                .child(
                    col()
                        .w(170.0)
                        .h_full()
                        .padding(10.0)
                        .gap(2.0)
                        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
                        .child(nav(SettingsTab::Accounts, "Accounts", &icons::PEOPLE))
                        .child(nav(SettingsTab::Integrations, "Integrations", &icons::CODE))
                        .child(nav(SettingsTab::Git, "Git", &icons::GIT_COMMIT))
                        .child(nav(
                            SettingsTab::Appearance,
                            "Appearance",
                            &rune_theme_opencode::icons::EYE,
                        ))
                        .child(nav(
                            SettingsTab::Prompts,
                            "Prompts",
                            &rune_theme_opencode::icons::PROMPT,
                        ))
                        .child(nav(SettingsTab::Advanced, "Advanced", &icons::GEAR)),
                )
                .child(
                    col()
                        .key(format!("prefs-content-{tab:?}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .padding(20.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .transition(Transition::opacity())
                        .transition_motion(SPRING_POPOVER, SPRING_POPOVER)
                        .child(content),
                ),
        )
        .child(footer)
}

const GITHUB_API: &str = "https://api.github.com";

fn section_title(t: &GitTheme, label: &str) -> El {
    text(label.to_string()).font(FONT_UI_SEMIBOLD).color(t.text)
}

fn account_card(t: &GitTheme, account: &GitAccount) -> El {
    let host = account
        .endpoint
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("api.")
        .trim_end_matches("/api/v3")
        .to_string();
    let id = account.id.clone();
    row()
        .key(format!("account-{}", account.login))
        .w_full()
        .padding(10.0)
        .gap(10.0)
        .center_y()
        .radius(RADIUS)
        .fill(t.box_alt_bg)
        .border(1.0, t.border_muted)
        .child(theme::avatar_badge(&account.name, 32.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(if account.name.is_empty() {
                        account.login.as_str()
                    } else {
                        account.name.as_str()
                    })
                    .font(FONT_UI_SEMIBOLD)
                    .color(t.text)
                    .truncate(),
                )
                .child(
                    text(format!("@{} · {host}", account.login))
                        .font(FONT_SM)
                        .color(t.text_secondary)
                        .truncate(),
                ),
        )
        .child(
            row()
                .h(18.0)
                .px(7.0)
                .gap(4.0)
                .center()
                .radius(9.0)
                .fill(t.success_bg)
                .child(icon(&icons::CHECK, 10.0).color(t.success))
                .child(
                    text(if account.is_enterprise {
                        "Enterprise"
                    } else {
                        "Signed in"
                    })
                    .font(FONT_SM_SEMIBOLD)
                    .color(t.success),
                ),
        )
        .child(theme::secondary_button(
            t,
            format!("account-sign-out-{}", account.login),
            "Sign out",
            true,
            move |s: &mut AppState, _| {
                s.store.accounts.retain(|a| a.id != id);
                s.save_prefs();
            },
        ))
}

/// A masked single-line field for tokens, in the same Rune frame as theme::input_box.
fn secret_box(
    t: &GitTheme,
    key: &str,
    edit: &TextEdit,
    placeholder: &str,
    access: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    let k = theme::kit(t.dark);
    let field = row()
        .w_full()
        .h(CONTROL_HEIGHT)
        .px(8.0)
        .center_y()
        .radius(RADIUS)
        .fill(t.raised_bg)
        .focus_within_ring(1.0, -1.0, t.focus)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .center_y()
                .clip_rounded(0.0)
                .child(
                    text_input(edit, FONT_UI)
                        .key(key)
                        .label("Personal access token")
                        .grow(1.0)
                        .min_w(0.0)
                        .single_line()
                        .secure()
                        .no_focus_ring()
                        .color(t.text)
                        .placeholder(placeholder, t.text_muted)
                        .caret(t.text, t.accent.alpha(0.35))
                        .on_edit(access),
                ),
        );
    k.elevate(field, k.elevation.input())
}

/// GitHub Desktop's appearance picker, in Rune's flat style: a miniature of the app drawn in
/// that theme's own tokens (System shows dark and light side by side), a radio and a label.
fn theme_card(t: &GitTheme, label: &str, target: ThemePreference, current: ThemePreference) -> El {
    let selected = target == current;
    let preview = match target {
        ThemePreference::Dark => mini_app(&GitTheme::for_mode(true)),
        ThemePreference::Light => mini_app(&GitTheme::for_mode(false)),
        ThemePreference::System => row()
            .w_full()
            .h_full()
            .child(mini_app(&GitTheme::for_mode(true)).w_frac(0.5))
            .child(mini_app(&GitTheme::for_mode(false)).w_frac(0.5)),
    };
    let frame = col()
        .w_full()
        .h(96.0)
        .padding(3.0)
        .radius(11.0)
        .border(
            2.0,
            if selected {
                t.accent
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_border(if selected {
            t.accent
        } else {
            t.border_contrast
        })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(
            col()
                .w_full()
                .h_full()
                .radius(8.0)
                .clip_rounded(8.0)
                .border(1.0, t.border)
                .child(preview),
        );
    col()
        .key(format!("prefs-theme-{}", label.to_lowercase()))
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut AppState, tx: &mut rune::Tx| {
            tx.color_motion(rune::Spring::NONE);
            s.store.prefs.theme = target;
            s.save_prefs();
        })
        .child(frame)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(radio_dot(t, selected))
                .child(
                    text(label.to_string())
                        .font(if selected { FONT_UI_SEMIBOLD } else { FONT_UI })
                        .color(t.text),
                ),
        )
}

/// A tiny GitHub Desktop: toolbar, sidebar with a selected row, and a diff with an added and
/// a removed line, all in the given theme's colours.
fn mini_app(p: &GitTheme) -> El {
    let line = |w: f32, c: Color| el().h(3.0).w_frac(w).radius(1.5).fill(c);
    let sidebar = col()
        .w_frac(0.36)
        .h_full()
        .fill(p.box_bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .py(5.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .px(4.0)
                .child(line(0.7, p.text_muted.alpha(0.6))),
        )
        .child(
            row()
                .w_full()
                .h(8.0)
                .px(4.0)
                .center_y()
                .fill(p.accent)
                .child(line(0.6, p.text_on_accent.alpha(0.85))),
        )
        .child(
            row()
                .w_full()
                .px(4.0)
                .child(line(0.8, p.text_muted.alpha(0.6))),
        )
        .child(
            row()
                .w_full()
                .px(4.0)
                .child(line(0.55, p.text_muted.alpha(0.6))),
        );
    let diff_line = |fill: Color, w: f32, ink: Color| {
        row()
            .w_full()
            .h(7.0)
            .px(4.0)
            .center_y()
            .fill(fill)
            .child(line(w, ink))
    };
    let diff = col()
        .grow(1.0)
        .h_full()
        .fill(p.bg)
        .py(5.0)
        .gap(1.0)
        .child(diff_line(p.bg, 0.6, p.text_muted.alpha(0.5)))
        .child(diff_line(p.diff_del_bg, 0.75, p.diff_del_text.alpha(0.7)))
        .child(diff_line(p.diff_add_bg, 0.55, p.diff_add_text.alpha(0.7)))
        .child(diff_line(p.diff_add_bg, 0.7, p.diff_add_text.alpha(0.7)))
        .child(diff_line(p.bg, 0.45, p.text_muted.alpha(0.5)));
    col()
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(
            row()
                .w_full()
                .h(14.0)
                .px(5.0)
                .gap(3.0)
                .center_y()
                .fill(p.toolbar_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
                .child(
                    el().size(4.0, 4.0)
                        .radius(2.0)
                        .fill(p.text_muted.alpha(0.5)),
                )
                .child(
                    el().size(4.0, 4.0)
                        .radius(2.0)
                        .fill(p.text_muted.alpha(0.5)),
                )
                .child(
                    el().size(4.0, 4.0)
                        .radius(2.0)
                        .fill(p.text_muted.alpha(0.5)),
                )
                .child(
                    el().w(18.0)
                        .h(3.0)
                        .ml(4.0)
                        .radius(1.5)
                        .fill(p.text_muted.alpha(0.6)),
                ),
        )
        .child(row().w_full().grow(1.0).child(sidebar).child(diff))
}

fn pr_checks(s: &AppState, t: &GitTheme, pr_number: u64) -> El {
    let Some(pr) = s.pull_requests.iter().find(|p| p.number == pr_number) else {
        return dialog_card(t, "dialog-checks", "Checks", 520.0)
            .child(dialog_body().child(hint_text(
                t,
                format!("Pull request #{pr_number} was not found."),
            )))
            .child(dialog_footer(t).child(close_button(t)));
    };

    let mut list = col()
        .w_full()
        .max_h(280.0)
        .padding(4.0)
        .gap(1.0)
        .radius(RADIUS)
        .fill(t.box_alt_bg)
        .box_shadow(rune::Shadow {
            spread: 1.0,
            color: t.border_muted,
            ..Default::default()
        })
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if pr.checks.is_empty() {
        list = list.child(
            text("No checks have run for this pull request.")
                .font(FONT_UI)
                .color(t.text_muted)
                .padding(8.0),
        );
    }
    for check in &pr.checks {
        let mut check_row = row()
            .key(format!("check-{}", check.id))
            .w_full()
            .min_h(34.0)
            .px(8.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .child(icon(t.check_icon(check.status), 14.0).color(t.check_color(check.status)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(check.name.as_str())
                            .font(FONT_UI)
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(check.app_name.as_str())
                            .font(FONT_SM)
                            .color(t.text_secondary)
                            .truncate(),
                    ),
            );
        if let Some(secs) = check.duration_secs {
            check_row = check_row.child(
                text(format_duration(secs))
                    .font(FONT_SM_NUM)
                    .color(t.text_muted),
            );
        }
        list = list.child(check_row);
    }

    let header = dialog_subtitle(t, pr.title.as_str());
    let body = dialog_body().child(header).child(list);
    let title = format!("Checks for #{pr_number}");
    if pr.checks.is_empty() {
        return dialog_card(t, "dialog-checks", &title, 520.0)
            .child(body)
            .child(
                dialog_footer(t)
                    .child(refresh_checks_button(s, t, pr))
                    .child(el().grow(1.0))
                    .child(close_button(t)),
            );
    }

    let mut run_ids: Vec<u64> = pr.checks.iter().filter_map(|c| c.workflow_run_id).collect();
    run_ids.sort_unstable();
    run_ids.dedup();
    let mut failed_run_ids: Vec<u64> = pr
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Failure)
        .filter_map(|c| c.workflow_run_id)
        .collect();
    failed_run_ids.sort_unstable();
    failed_run_ids.dedup();
    let account = s.active_account().cloned();
    let target = s.selected_repo().and_then(|r| {
        r.github_owner_repo()
            .map(|(owner, name)| (owner.to_string(), name.to_string()))
    });
    let can_rerun = account.is_some() && target.is_some() && !run_ids.is_empty();
    let failed_account = account.clone();
    let failed_target = target.clone();

    dialog_card(t, "dialog-checks", &title, 520.0)
        .child(body)
        .child(
            dialog_footer(t)
                .child(refresh_checks_button(s, t, pr))
                .child(el().grow(1.0))
                .child(close_button(t))
                .child(theme::secondary_button(
                    t,
                    "checks-rerun-failed",
                    "Re-run failed",
                    can_rerun && !failed_run_ids.is_empty(),
                    move |s: &mut AppState, _| {
                        let (Some(account), Some((owner, repo))) =
                            (failed_account.clone(), failed_target.clone())
                        else {
                            return;
                        };
                        for run_id in &failed_run_ids {
                            s.send_bg(BgCommand::RerunWorkflow {
                                account: account.clone(),
                                owner: owner.clone(),
                                repo: repo.clone(),
                                run_id: *run_id,
                                failed_only: true,
                            });
                        }
                    },
                ))
                .child(theme::primary_button(
                    t,
                    "checks-rerun-all",
                    "Re-run all",
                    can_rerun,
                    move |s: &mut AppState, _| {
                        let (Some(account), Some((owner, repo))) =
                            (account.clone(), target.clone())
                        else {
                            return;
                        };
                        for run_id in &run_ids {
                            s.send_bg(BgCommand::RerunWorkflow {
                                account: account.clone(),
                                owner: owner.clone(),
                                repo: repo.clone(),
                                run_id: *run_id,
                                failed_only: false,
                            });
                        }
                    },
                )),
        )
}

/// Asks GitHub for the head commit's check runs again (the toolbar badge and this list update
/// when they arrive).
fn refresh_checks_button(s: &AppState, t: &GitTheme, pr: &PullRequest) -> El {
    let account = s.active_account().cloned();
    let target = s.selected_repo().and_then(|r| {
        r.github_owner_repo()
            .map(|(owner, name)| (owner.to_string(), name.to_string()))
    });
    let sha = pr.head_sha.clone();
    let enabled = account.is_some() && target.is_some();
    theme::secondary_button(
        t,
        "checks-refresh",
        "Refresh checks",
        enabled,
        move |s: &mut AppState, _| {
            let (Some(account), Some((owner, repo))) = (account.clone(), target.clone()) else {
                return;
            };
            s.send_bg(BgCommand::FetchCheckRuns {
                account,
                owner,
                repo,
                sha: sha.clone(),
            });
            s.push_toast("Refreshing checks…", false);
        },
    )
}

fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("Changes tab", "⌘1"),
    ("History tab", "⌘2"),
    ("Repositories", "⌘T"),
    ("Branches", "⌘B"),
    ("Worktrees", "⌘⇧W"),
    ("New branch", "⌘⇧N"),
    ("New repository", "⌘N"),
    ("Clone repository", "⌘⇧O"),
    ("Add local repository", "⌘O"),
    ("Fetch origin", "⌘⇧F"),
    ("Pull origin", "⌘⇧P"),
    ("Push origin", "⌘P"),
    ("Filter changes", "⌘F"),
    ("Merge branch", "⌘⇧M"),
    ("Stash all changes", "⌘⇧S"),
    ("Open in editor", "⌘⇧A"),
    ("View on GitHub", "⌘⇧G"),
    ("Preferences", "⌘,"),
    ("Keyboard shortcuts", "⌘/"),
    ("Undo last commit", "⌘Z"),
    ("Commit changes", "⌘Enter"),
    ("Open in shell", "⌃\u{60}"),
    ("Close dialog", "Esc"),
];

/// Shortcut glyphs for this platform: Command on macOS, Ctrl+ on Windows and Linux.
fn shortcut_keys(keys: &str) -> String {
    if cfg!(target_os = "macos") {
        keys.to_string()
    } else {
        keys.replace('⌘', "Ctrl+")
            .replace('⇧', "Shift+")
            .replace('⌃', "Ctrl+")
    }
}

fn keyboard_shortcuts(t: &GitTheme) -> El {
    let split = SHORTCUTS.len().div_ceil(2);
    let column = |items: &[(&str, &str)], side: &str| -> El {
        let mut list = col().grow(1.0).min_w(0.0);
        for (label, keys) in items {
            list = list.child(
                row()
                    .key(format!("shortcut-{side}-{label}"))
                    .w_full()
                    .h(26.0)
                    .gap(12.0)
                    .center_y()
                    .child(
                        text(*label)
                            .font(FONT_UI)
                            .color(t.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(theme::kbd(t, shortcut_keys(keys))),
            );
        }
        list
    };
    dialog_card(t, "dialog-shortcuts", "Keyboard shortcuts", 560.0)
        .child(
            dialog_body().child(
                row()
                    .w_full()
                    .gap(32.0)
                    .items_start()
                    .child(column(&SHORTCUTS[..split], "left"))
                    .child(column(&SHORTCUTS[split..], "right")),
            ),
        )
        .child(dialog_footer(t).child(close_button(t)))
}

fn about(t: &GitTheme) -> El {
    dialog_card(t, "dialog-about", "About Graft", 480.0)
        .child(
            col()
                .w_full()
                .padding(28.0)
                .gap(8.0)
                .items_center()
                .child(
                    row()
                        .size(64.0, 64.0)
                        .center()
                        .radius(16.0)
                        .fill(t.box_alt_bg)
                        .border(1.0, t.border_muted)
                        .mb(8.0)
                        .child(
                            icon(&icons::GIT_BRANCH, 30.0)
                                .color(rune_theme_opencode::brand(t.dark)),
                        ),
                )
                .child(text("Graft").font(FONT_LG).color(t.text))
                .child(
                    text(format!("Version {}", env!("CARGO_PKG_VERSION")))
                        .font(FONT_SM_NUM)
                        .color(t.text_muted),
                )
                .child(
                    text("A blazing-fast native Rune recreation of GitHub Desktop 3.6.3.")
                        .w_full()
                        .font(FONT_UI)
                        .color(t.text_secondary)
                        .wrap()
                        .align(Align::Center),
                ),
        )
        .child(dialog_footer(t).child(close_button(t)))
}

/// In-window context menu, opened at the pointer and dismissed from anywhere outside. It hangs
/// from a zero-size anchor at the pointer, so Rune flips it above the pointer near the window's
/// bottom edge and keeps it inside the window on both axes.
pub fn context_menu_overlay(s: &AppState, t: &GitTheme) -> Option<El> {
    let menu = s.context_menu.as_ref()?;
    let anchor = "context-menu-anchor";
    let mut panel = col()
        .key("context-menu")
        .role("menu")
        .modal(true, |s: &mut AppState| s.context_menu = None)
        .anchored_fit(anchor, Side::Bottom, Align::Start, 0.0)
        .min_w(220.0)
        .max_w(320.0)
        .padding(4.0)
        .fill(t.raised_bg)
        .radius(8.0)
        .transition(Transition::offset(0.0, -4.0).combined(Transition::opacity()))
        .transition_motion(SPRING_POPOVER, SPRING_POPOVER);
    panel = theme::floating(t, panel);
    for (index, item) in menu.items.iter().enumerate() {
        match item {
            ContextMenuItem::Separator => {
                panel = panel.child(h_divider_keyed(t, &format!("context-separator-{index}")));
            }
            ContextMenuItem::Action {
                label,
                shortcut,
                danger,
                enabled,
                action,
            } => {
                let action = action.clone();
                let color = if *danger { t.danger } else { t.text };
                let mut entry = row()
                    .key(format!("context-item-{index}"))
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(16.0)
                    .center_y()
                    .radius(RADIUS_SM)
                    .child(
                        text(label.clone())
                            .font(FONT_UI)
                            .color(color)
                            .group_color(t.text_on_accent)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    );
                if let Some(shortcut) = shortcut {
                    entry = entry.child(
                        text(shortcut.clone())
                            .font(FONT_SM_NUM)
                            .color(t.text_muted)
                            .group_color(t.text_on_accent),
                    );
                }
                if *enabled {
                    entry = entry
                        .hover_group()
                        .hover_fill(t.accent)
                        .hover_motion(HOVER_IN, HOVER_OUT)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState| s.execute_context_action(action.clone()));
                } else {
                    entry = entry.opacity(0.45);
                }
                panel = panel.child(entry);
            }
        }
    }
    Some(
        el().key("context-menu-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .child(
                el().key(anchor)
                    .absolute(menu.x, menu.y)
                    .size(0.0, 0.0)
                    .unmirrored()
                    .a11y_hidden(),
            )
            .child(panel),
    )
}

/// Bottom-right stack of flat toasts, each counting down with a hairline progress bar.
pub fn toast_overlay(s: &AppState, t: &GitTheme) -> Option<El> {
    if s.toasts.is_empty() {
        return None;
    }
    let mut stack = col()
        .key("toast-stack")
        .pin(None, None, Some(16.0), Some(16.0))
        .items_end()
        .gap(8.0);
    for toast in &s.toasts {
        let id = toast.id;
        let accent = if toast.is_error { t.danger } else { t.success };
        let glyph = if toast.is_error {
            &icons::ALERT
        } else {
            &icons::CHECK
        };
        let remaining = ((toast.expires_at - s.clock_secs) / 4.0).clamp(0.0, 1.0) as f32;
        stack = stack.child(theme::floating(
            t,
            col()
                .key(format!("toast-{id}"))
                .w(300.0)
                .fill(t.raised_bg)
                .radius(8.0)
                .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
                .transition_motion(SPRING_POPOVER, SPRING_POPOVER)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| s.toasts.retain(|n| n.id != id))
                .child(
                    row()
                        .w_full()
                        .padding(10.0)
                        .px(12.0)
                        .gap(8.0)
                        .items_start()
                        .child(icon(glyph, 14.0).color(accent))
                        .child(
                            text(toast.message.as_str())
                                .font(FONT_UI)
                                .color(t.text)
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .h(2.0)
                        .px(8.0)
                        .mb(3.0)
                        .child(el().h(2.0).radius(1.0).w_frac(remaining).fill(accent)),
                ),
        ));
    }
    Some(stack)
}
