//! Rune / OpenCode design tokens (rune_theme_opencode::kit + rune_theme_opencode::theme)
//! poured into GitHub Desktop 3.6.3's exact layout metrics, plus the shared flat primitives
//! (buttons, checkbox, fields, badges, hairlines) every pane builds from.

use git_core::{CheckStatus, FileStatusKind};
use rune::{
    Color, Cursor, Curve, Easing, El, Icon, Spring, TextEdit, TextStyle, Tx, col, el, icon, row,
    text, text_input,
};
use rune_kit::Kit;
use rune_kit::syntax::{Syntax, SyntaxTheme};

use crate::icons;

/// Exact GitHub Desktop layout metrics (app/styles/_variables.scss).
/// Exact GitHub Desktop 28px macOS/Windows titlebar strip above the 50px toolbar.
/// On Linux we use the native OS frame (0px custom strip), matching GitHub Desktop.
pub const TITLEBAR_HEIGHT: f32 = 28.0;
pub const TOOLBAR_HEIGHT: f32 = 50.0;

/// The browser build keeps the strip too, so the page shows the window as macOS draws it (and as
/// its still, rendered on macOS, does), without the window's controls.
#[inline]
pub const fn titlebar_strip_height() -> f32 {
    if cfg!(any(target_os = "macos", target_os = "windows", target_arch = "wasm32")) {
        TITLEBAR_HEIGHT
    } else {
        0.0
    }
}

/// Whether shortcuts read as macOS writes them (⌘, ⇧): on a Mac, and in a browser on an Apple
/// device.
pub fn mac_keys() -> bool {
    #[cfg(target_arch = "wasm32")]
    return crate::web::apple();
    #[cfg(not(target_arch = "wasm32"))]
    cfg!(target_os = "macos")
}

#[inline]
pub const fn top_chrome_height() -> f32 {
    titlebar_strip_height() + TOOLBAR_HEIGHT
}
pub const TAB_BAR_HEIGHT: f32 = 29.0;
pub const FILE_ROW_HEIGHT: f32 = 29.0;
pub const COMMIT_ROW_HEIGHT: f32 = 50.0;
pub const DIFF_LINE_HEIGHT: f32 = 20.0;
pub const SIDEBAR_MIN_W: f32 = 200.0;
pub const SIDEBAR_MAX_W: f32 = 520.0;
pub const COMMIT_FILES_MIN_W: f32 = 180.0;
pub const COMMIT_FILES_MAX_W: f32 = 460.0;
/// GitHub Desktop's --spacing (10px) and --spacing-half.
pub const SPACING: f32 = 10.0;
pub const SPACING_HALF: f32 = 5.0;
/// GitHub Desktop's 25px --button-height / text field height plus Rune's 1px hairline.
pub const CONTROL_HEIGHT: f32 = 26.0;
/// Rune radius scale (md 6, sm 4); md is also GitHub Desktop's --border-radius.
pub const RADIUS: f32 = 6.0;
pub const RADIUS_SM: f32 = 4.0;

/// Smooth critically-damped Rune springs (bounce = 0, matching the kit's motion tokens).
pub const SPRING_POPOVER: Spring = Spring::new(0.24, 0.0);
pub const SPRING_TAB: Spring = Spring::new(0.28, 0.0);
pub const SPRING_PANEL: Spring = Spring::new(0.32, 0.0);
pub const SPRING_UNDO: Spring = Spring::new(0.35, 0.0);
/// Hover lands immediately and leaves over 100 ms, as the web kit's transitions do.
pub const HOVER_IN: Curve = Curve::tween(0.0, Easing::LINEAR);
pub const HOVER_OUT: Curve = Curve::tween(0.10, Easing::EASE_OUT);

/// GitHub Desktop's 12px UI scale set in Rune's Inter (variable weights 440 / 530 / 600).
pub const FONT_UI: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0);
pub const FONT_UI_MEDIUM: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0);
pub const FONT_UI_SEMIBOLD: TextStyle = TextStyle::new(12.0, 600.0).lh(16.0);
pub const FONT_UI_NUM: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0).features("'tnum' 1");
pub const FONT_SM: TextStyle = TextStyle::new(11.0, 440.0).lh(15.0).tracking(0.05);
pub const FONT_SM_MEDIUM: TextStyle = TextStyle::new(11.0, 530.0).lh(15.0).tracking(0.05);
pub const FONT_SM_SEMIBOLD: TextStyle = TextStyle::new(11.0, 600.0).lh(15.0).tracking(0.05);
pub const FONT_SM_NUM: TextStyle = TextStyle::new(11.0, 530.0)
    .lh(15.0)
    .tracking(0.05)
    .features("'tnum' 1");
pub const FONT_XS: TextStyle = TextStyle::new(10.0, 600.0)
    .lh(13.0)
    .tracking(0.1)
    .features("'tnum' 1");
pub const FONT_MD: TextStyle = TextStyle::new(14.0, 600.0).lh(19.0).tracking(-0.05);
pub const FONT_LG: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0).tracking(-0.2);
pub const FONT_XL: TextStyle = TextStyle::new(26.0, 380.0).lh(32.0).tracking(-0.4);
/// IBM Plex Mono at 12px: every glyph advances 0.6 em (MONO_ADVANCE).
pub const FONT_DIFF: TextStyle = TextStyle::new(12.0, 400.0).mono().lh(20.0);
pub const FONT_DIFF_NUM: TextStyle = TextStyle::new(11.0, 400.0)
    .mono()
    .lh(20.0)
    .features("'tnum' 1");
pub const FONT_MONO_SM: TextStyle = TextStyle::new(11.0, 400.0).mono().lh(15.0);
/// Advance of one FONT_DIFF glyph (IBM Plex Mono is 600 units per 1000 em).
pub const MONO_ADVANCE: f32 = 12.0 * 0.6;

/// top composited over the opaque base: Rune's translucent overlay tokens resolved to a solid
/// colour, for fills other content scrolls underneath (sticky gutters, hover rows).
#[inline]
pub fn over(top: Color, base: Color) -> Color {
    base.mix(top.alpha(1.0), top.a).alpha(1.0)
}

/// The Rune kit for an appearance (palette, elevation shadows, radii, motion).
#[inline]
pub fn kit(dark: bool) -> &'static Kit {
    rune_theme_opencode::kit(dark)
}

/// One colour token of the OpenCode theme by name (syntax-keyword, surface-diff-add-base, ...).
#[inline]
fn token(dark: bool, name: &str) -> Color {
    rune_theme_opencode::theme(dark).color(name)
}

/// Every colour the app paints, resolved from Rune's OpenCode tokens and laid out along
/// GitHub Desktop's surface hierarchy (toolbar, sidebar, panes, headers, diff gutter).
#[derive(Clone, Copy, Debug)]
pub struct GitTheme {
    pub dark: bool,

    // Core surfaces
    pub bg: Color,
    pub box_bg: Color,
    pub box_alt_bg: Color,
    pub box_hover_bg: Color,
    pub box_selected_bg: Color,
    pub box_selected_active_bg: Color,
    pub raised_bg: Color,
    pub hover_overlay: Color,
    pub border: Color,
    pub border_muted: Color,
    pub border_contrast: Color,
    pub focus: Color,
    pub overlay_scrim: Color,
    pub foldout_scrim: Color,

    // Text
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub text_on_accent: Color,
    pub link: Color,

    // Toolbar (Rune's deep chrome in dark, a crisp hairlined layer in light)
    pub toolbar_bg: Color,
    pub toolbar_border: Color,
    pub toolbar_hover_bg: Color,
    pub toolbar_active_bg: Color,
    pub toolbar_active_text: Color,
    pub toolbar_text: Color,
    pub toolbar_secondary: Color,
    pub toolbar_badge_bg: Color,

    // Tabs
    pub tab_bg: Color,
    pub tab_hover_bg: Color,
    pub tab_active_bar: Color,
    pub tab_count_bg: Color,

    // Accent, buttons & state colours
    pub accent: Color,
    pub accent_hover: Color,
    pub secondary_btn_bg: Color,
    pub secondary_btn_hover_bg: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub danger_border: Color,
    pub warning: Color,
    pub warning_bg: Color,
    pub warning_border: Color,
    pub success: Color,
    pub success_bg: Color,
    pub success_border: Color,

    // Git file status colours
    pub status_new: Color,
    pub status_modified: Color,
    pub status_deleted: Color,
    pub status_renamed: Color,
    pub status_conflicted: Color,

    // Diff (OpenCode surface-diff-* / text-diff-*)
    pub diff_bg: Color,
    pub diff_gutter_bg: Color,
    pub diff_border: Color,
    pub diff_line_num: Color,
    pub diff_add_bg: Color,
    pub diff_add_gutter_bg: Color,
    pub diff_add_word_bg: Color,
    pub diff_add_text: Color,
    pub diff_del_bg: Color,
    pub diff_del_gutter_bg: Color,
    pub diff_del_word_bg: Color,
    pub diff_del_text: Color,
    pub diff_hunk_bg: Color,
    pub diff_hunk_gutter_bg: Color,
    pub diff_hunk_text: Color,
    pub diff_selected_bar: Color,
    pub diff_unselected_bar: Color,
    pub diff_empty_bg: Color,

    // Syntax (OpenCode syntax-*)
    pub syn_keyword: Color,
    pub syn_string: Color,
    pub syn_comment: Color,
    pub syn_type: Color,
    pub syn_function: Color,
    pub syn_property: Color,
    pub syn_number: Color,
    pub syn_variable: Color,
    pub syn_punctuation: Color,
    pub syn_operator: Color,
    pub syn_regex: Color,

    // Badges & chips
    pub badge_bg: Color,
    pub badge_text: Color,
    pub co_author_bg: Color,
    pub co_author_border: Color,
    pub suggested_bg: Color,
}

impl GitTheme {
    pub fn for_mode(dark: bool) -> Self {
        Self::from_rune(dark)
    }

    /// Both appearances come from the same Rune tokens; only which layer plays which
    /// GitHub Desktop role differs (dark sinks the chrome, light lifts the content to white).
    fn from_rune(dark: bool) -> Self {
        let k = kit(dark);
        let c = &k.c;
        let tk = |name: &str| token(dark, name);

        let bg = c.bg_base;
        let box_bg = if dark { c.page } else { c.bg_base };
        let box_alt_bg = if dark { c.surface_base } else { c.layer_01 };
        let toolbar_bg = c.bg_deep;
        let accent = c.bg_accent;
        let border = c.border_base;
        let raised_bg = if dark { c.layer_01 } else { bg };
        let secondary_btn_bg = over(c.bg_button_neutral, raised_bg);

        // Diff tints: OpenCode's surface-diff-* steps; word highlights mix a further step of the
        // text-diff-* ink in, so changed tokens read without any glow.
        let add_text = tk("text-diff-add-base");
        let del_text = tk("text-diff-delete-base");
        let (add_bg, add_gutter, del_bg, del_gutter) = if dark {
            (
                tk("surface-diff-add-weak").mix(bg, 0.3),
                tk("surface-diff-add-strong").mix(tk("surface-diff-add-weak"), 0.35),
                tk("surface-diff-delete-weak").mix(bg, 0.3),
                tk("surface-diff-delete-strong").mix(tk("surface-diff-delete-weak"), 0.35),
            )
        } else {
            (
                tk("surface-diff-add-weak").mix(tk("surface-diff-add-base"), 0.55),
                tk("surface-diff-add-base"),
                tk("surface-diff-delete-weak").mix(tk("surface-diff-delete-base"), 0.7),
                tk("surface-diff-delete-base").mix(tk("surface-diff-delete-strong"), 0.35),
            )
        };
        let (add_word, del_word) = if dark {
            (
                add_gutter.mix(add_text, 0.24),
                del_gutter.mix(del_text, 0.24),
            )
        } else {
            (
                tk("surface-diff-add-strong"),
                tk("surface-diff-delete-strong"),
            )
        };
        let (hunk_bg, hunk_gutter) = if dark {
            (
                tk("surface-diff-hidden-weak"),
                tk("surface-diff-hidden-base"),
            )
        } else {
            (
                tk("surface-diff-hidden-weak").mix(bg, 0.45),
                tk("surface-diff-hidden-weak"),
            )
        };
        // Context lines share the code's own surface (OpenCode's flat diff); only changed and
        // hunk rows tint their gutter, and a 1px hairline closes it off.
        let gutter = bg;
        let quiet_fill = if dark { c.layer_02 } else { c.layer_03 };

        Self {
            dark,
            bg,
            box_bg,
            box_alt_bg,
            box_hover_bg: over(c.hover, box_bg),
            box_selected_bg: quiet_fill,
            box_selected_active_bg: accent,
            raised_bg,
            hover_overlay: c.hover,
            border,
            border_muted: c.border_muted,
            border_contrast: c.border_strong,
            focus: c.border_focus,
            overlay_scrim: c.scrim,
            foldout_scrim: Color::BLACK.alpha(if dark { 0.32 } else { 0.10 }),

            text: c.text_base,
            text_secondary: c.text_muted,
            text_muted: c.text_faint,
            text_on_accent: c.text_contrast,
            link: c.text_accent,

            toolbar_bg,
            toolbar_border: border,
            toolbar_hover_bg: over(c.hover, toolbar_bg),
            toolbar_active_bg: bg,
            toolbar_active_text: c.text_base,
            toolbar_text: c.text_base,
            toolbar_secondary: c.text_muted,
            toolbar_badge_bg: quiet_fill,

            tab_bg: box_bg,
            tab_hover_bg: over(c.hover, box_bg),
            tab_active_bar: accent,
            tab_count_bg: quiet_fill,

            accent,
            accent_hover: accent.mix(c.white, 0.1),
            secondary_btn_bg,
            secondary_btn_hover_bg: over(c.hover, secondary_btn_bg),
            danger: c.danger.fg,
            danger_bg: c.danger.bg,
            danger_border: c.danger.border,
            warning: c.warning.fg,
            warning_bg: c.warning.bg,
            warning_border: c.warning.border,
            success: c.success.fg,
            success_bg: c.success.bg,
            success_border: c.success.border,

            status_new: c.success.fg,
            status_modified: c.warning.fg,
            status_deleted: c.danger.fg,
            status_renamed: c.info.fg,
            status_conflicted: rune_theme_opencode::brand(dark),

            diff_bg: bg,
            diff_gutter_bg: gutter,
            diff_border: border,
            diff_line_num: c.text_faint,
            diff_add_bg: add_bg,
            diff_add_gutter_bg: add_gutter,
            diff_add_word_bg: add_word,
            diff_add_text: add_text,
            diff_del_bg: del_bg,
            diff_del_gutter_bg: del_gutter,
            diff_del_word_bg: del_word,
            diff_del_text: del_text,
            diff_hunk_bg: hunk_bg,
            diff_hunk_gutter_bg: hunk_gutter,
            diff_hunk_text: c.text_muted,
            diff_selected_bar: accent,
            diff_unselected_bar: if dark { c.layer_03 } else { c.layer_04 },
            diff_empty_bg: tk("surface-diff-skip-base").mix(bg, if dark { 0.0 } else { 0.4 }),

            syn_keyword: tk("syntax-keyword"),
            syn_string: tk("syntax-string"),
            syn_comment: tk("syntax-comment"),
            syn_type: tk("syntax-type"),
            syn_function: tk("syntax-property"),
            syn_property: tk("syntax-info"),
            syn_number: tk("syntax-constant"),
            syn_variable: tk("syntax-variable"),
            syn_punctuation: tk("syntax-punctuation"),
            syn_operator: tk("syntax-operator"),
            syn_regex: tk("syntax-regexp"),

            badge_bg: quiet_fill,
            badge_text: c.text_base,
            co_author_bg: c.info.bg,
            co_author_border: c.info.border,
            suggested_bg: c.info.bg.mix(bg, if dark { 0.55 } else { 0.35 }),
        }
    }

    /// The Rune syntax theme with every kind coloured by OpenCode's own syntax-* tokens.
    pub fn syntax(&self) -> SyntaxTheme {
        SyntaxTheme::from_kit(kit(self.dark))
            .with(Syntax::Keyword, self.syn_keyword)
            .with(Syntax::String, self.syn_string)
            .with(Syntax::Number, self.syn_number)
            .with(Syntax::Comment, self.syn_comment)
            .with(Syntax::Type, self.syn_type)
            .with(Syntax::Function, self.syn_function)
            .with(Syntax::Property, self.syn_property)
            .with(Syntax::Punctuation, self.syn_punctuation)
            .with(Syntax::Operator, self.syn_operator)
            .with(Syntax::Variable, self.syn_variable)
            .with(Syntax::Parameter, self.syn_variable)
            .with(Syntax::Regex, self.syn_regex)
            .with(Syntax::Attribute, self.syn_function)
            .with(Syntax::Heading, self.syn_keyword)
            .with(Syntax::Link, self.syn_number)
            .with(Syntax::Inserted, self.diff_add_text)
            .with(Syntax::Deleted, self.diff_del_text)
    }

    pub fn status_color(&self, status: FileStatusKind) -> Color {
        match status {
            FileStatusKind::New | FileStatusKind::Untracked => self.status_new,
            FileStatusKind::Modified => self.status_modified,
            FileStatusKind::Deleted => self.status_deleted,
            FileStatusKind::Renamed | FileStatusKind::Copied => self.status_renamed,
            FileStatusKind::Conflicted => self.status_conflicted,
        }
    }

    pub fn status_icon(&self, status: FileStatusKind) -> &'static Icon {
        match status {
            FileStatusKind::New | FileStatusKind::Untracked => &icons::DIFF_ADDED,
            FileStatusKind::Modified => &icons::DIFF_MODIFIED,
            FileStatusKind::Deleted => &icons::DIFF_REMOVED,
            FileStatusKind::Renamed | FileStatusKind::Copied => &icons::DIFF_RENAMED,
            FileStatusKind::Conflicted => &icons::ALERT,
        }
    }

    pub fn check_color(&self, status: CheckStatus) -> Color {
        match status {
            CheckStatus::Success => self.success,
            CheckStatus::Failure => self.danger,
            CheckStatus::Pending => self.warning,
            CheckStatus::Neutral | CheckStatus::Skipped | CheckStatus::Cancelled => {
                self.text_secondary
            }
        }
    }

    pub fn check_icon(&self, status: CheckStatus) -> &'static Icon {
        match status {
            CheckStatus::Success => &icons::CHECK,
            CheckStatus::Failure => &icons::X,
            CheckStatus::Pending => &icons::DOT_FILL,
            CheckStatus::Neutral | CheckStatus::Skipped | CheckStatus::Cancelled => &icons::CLOCK,
        }
    }
}

/// Rune's floating elevation (0.5px ring + soft drops) for foldouts, menus and popovers.
pub fn floating(t: &GitTheme, e: El) -> El {
    let k = kit(t.dark);
    k.elevate(e, &k.elevation.floating)
}

/// Rune's overlay elevation for modal dialogs.
pub fn overlay(t: &GitTheme, e: El) -> El {
    let k = kit(t.dark);
    k.elevate(e, &k.elevation.overlay)
}

fn button_shell(key: impl Into<String>) -> El {
    row()
        .key(key)
        .h(CONTROL_HEIGHT)
        .px(12.0)
        .center()
        .gap(6.0)
        .radius(RADIUS)
        .hover_motion(HOVER_IN, HOVER_OUT)
}

/// Primary button: Rune accent fill, white semibold label, GitHub Desktop's control height.
pub fn primary_button<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    label: impl Into<String>,
    enabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut b = button_shell(key).fill(t.accent).child(
        text(label)
            .font(FONT_UI_SEMIBOLD)
            .color(t.text_on_accent)
            .truncate(),
    );
    if enabled {
        b = b
            .cursor(Cursor::Pointer)
            .hover_fill(t.accent_hover)
            .press_scale(0.98)
            .on_press_tx(on_press);
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// Secondary button: Rune's neutral button (soft fill with the kit's 0.5px ring and drop).
pub fn secondary_button<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    label: impl Into<String>,
    enabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let k = kit(t.dark);
    let shell = button_shell(key)
        .px(10.0)
        .fill(t.secondary_btn_bg)
        .child(text(label).font(FONT_UI_MEDIUM).color(t.text).truncate());
    let mut b = k.elevate(shell, &k.elevation.button_neutral);
    if enabled {
        b = b
            .cursor(Cursor::Pointer)
            .hover_fill(t.secondary_btn_hover_bg)
            .press_scale(0.98)
            .on_press_tx(on_press);
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// Destructive button: Rune's quiet danger state (tinted fill, danger ink and hairline).
pub fn danger_button<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    label: impl Into<String>,
    enabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut b = button_shell(key)
        .fill(t.danger_bg)
        .border(1.0, t.danger_border)
        .child(
            text(label)
                .font(FONT_UI_SEMIBOLD)
                .color(t.danger)
                .truncate(),
        );
    if enabled {
        b = b
            .cursor(Cursor::Pointer)
            .hover_fill(t.danger_bg.mix(t.danger, 0.12))
            .press_scale(0.98)
            .on_press_tx(on_press);
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// Square icon-only button with a quiet hover pill.
pub fn icon_button<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    active: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .size(size, size)
        .center()
        .radius(RADIUS_SM)
        .cursor(Cursor::Pointer)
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
        .press_scale(0.96)
        .on_press(on_press)
        .child(icon(glyph, 16.0).color(if active { t.text } else { t.text_secondary }))
}

/// Tri-state checkbox: 14px, Rune sm radius, accent fill when checked or mixed.
pub fn checkbox<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    checked: bool,
    indeterminate: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let active = checked || indeterminate;
    let mut box_el = el()
        .key(key)
        .size(14.0, 14.0)
        .radius(RADIUS_SM)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if active { t.accent } else { t.raised_bg })
        .border(1.0, if active { t.accent } else { t.border_contrast })
        .hover_motion(HOVER_IN, HOVER_OUT)
        .hover_border(if active { t.accent_hover } else { t.text_muted })
        .press_scale(0.94)
        .on_press_tx(on_press);
    if indeterminate {
        box_el = box_el.child(el().w(8.0).h(2.0).radius(1.0).fill(t.text_on_accent));
    } else if checked {
        box_el = box_el.child(icon(&icons::CHECK, 10.0).color(t.text_on_accent));
    }
    box_el
}

/// The boxed field frame both inputs share: Rune's input elevation, a crisp 1px focus ring
/// drawn just inside the box, and contents that stop at their padding.
fn field_frame(t: &GitTheme, body: El) -> El {
    let k = kit(t.dark);
    let frame = col()
        .w_full()
        .min_w(0.0)
        .radius(RADIUS)
        .fill(t.raised_bg)
        .focus_within_ring(1.0, -1.0, t.focus)
        .child(body);
    k.elevate(frame, k.elevation.input())
}

/// Compact single-line text field: 26px tall, 8px inner padding, value clipped at the padding
/// (as an input cuts its own text) so long text never runs into the border.
pub fn input_box<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    access: fn(&mut S) -> &mut TextEdit,
) -> El {
    input_with_trailing(t, key, edit, placeholder, access, None, None::<fn(&mut S)>)
}

/// input_box with a trailing slot inside the box (a counter, a clear button), kept clear of the
/// clipped value by a 6px gap; on_submit runs when Return is pressed in it (a form's default
/// action).
pub fn input_with_trailing<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    access: fn(&mut S) -> &mut TextEdit,
    trailing: Option<El>,
    on_submit: Option<impl Fn(&mut S) + 'static>,
) -> El {
    input_field(t, key, edit, placeholder, access, trailing, on_submit)
}

/// input_box that runs on_submit when Return is pressed in it (a search that reaches past the
/// loaded rows, a form's default action).
pub fn submit_input<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    access: fn(&mut S) -> &mut TextEdit,
    on_submit: impl Fn(&mut S) + 'static,
) -> El {
    input_field(t, key, edit, placeholder, access, None, Some(on_submit))
}

fn input_field<S: 'static, F: Fn(&mut S) + 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    access: fn(&mut S) -> &mut TextEdit,
    trailing: Option<El>,
    on_submit: Option<F>,
) -> El {
    let placeholder: String = placeholder.into();
    let mut field = text_input(edit, FONT_UI)
        .key(key)
        .label(placeholder.clone())
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .single_line()
        .no_focus_ring()
        .color(t.text)
        .placeholder(placeholder, t.text_muted)
        .caret(t.text, t.accent.alpha(0.35))
        .on_edit(access);
    if let Some(on_submit) = on_submit {
        field = field.on_submit(move |s: &mut S, _| on_submit(s));
    }
    let value = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .center_y()
        .clip_rounded(0.0)
        .child(field);
    let mut line = row()
        .w_full()
        .min_w(0.0)
        .h(CONTROL_HEIGHT)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(value);
    if let Some(trailing) = trailing {
        line = line.pr(4.0).child(trailing);
    }
    field_frame(t, line)
}

/// Multi-line text area in the same frame, with wrapped text clipped to its padding.
pub fn textarea_box<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    min_h: f32,
    access: fn(&mut S) -> &mut TextEdit,
) -> El {
    textarea_with_footer(t, key, edit, placeholder, min_h, access, None)
}

/// textarea_box with a footer row inside the same bordered box under a hairline
/// (GitHub Desktop's description action bar).
pub fn textarea_with_footer<S: 'static>(
    t: &GitTheme,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    min_h: f32,
    access: fn(&mut S) -> &mut TextEdit,
    footer: Option<El>,
) -> El {
    let placeholder: String = placeholder.into();
    let field = text_input(edit, FONT_UI)
        .key(key)
        .label(placeholder.clone())
        .w_full()
        .min_w(0.0)
        .no_focus_ring()
        .color(t.text)
        .placeholder(placeholder, t.text_muted)
        .caret(t.text, t.accent.alpha(0.35))
        .on_edit(access)
        .on_submit(move |s: &mut S, _| {
            access(s).insert("\n");
        });
    let mut body = col().w_full().min_w(0.0).child(
        col()
            .w_full()
            .min_w(0.0)
            .min_h(min_h)
            .px(8.0)
            .py(6.0)
            .clip_rounded(0.0)
            .child(field),
    );
    if let Some(footer) = footer {
        body = body.child(
            row()
                .w_full()
                .h(28.0)
                .px(4.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
                .child(footer),
        );
    }
    field_frame(t, body)
}

/// Count badge: a small pill with tabular numerals.
pub fn count_badge(_t: &GitTheme, value: impl Into<String>, bg: Color, fg: Color) -> El {
    row()
        .h(16.0)
        .min_w(16.0)
        .px(5.0)
        .center()
        .radius(8.0)
        .fill(bg)
        .child(text(value).font(FONT_XS).color(fg))
}

/// Keyboard shortcut chip (for example the Shift-Cmd-A chord), drawn like Rune's kbd.
pub fn kbd(t: &GitTheme, keys: impl Into<String>) -> El {
    row()
        .h(18.0)
        .px(5.0)
        .center()
        .radius(RADIUS_SM)
        .fill(t.box_alt_bg)
        .border(1.0, t.border)
        .child(text(keys).font(FONT_SM_NUM).color(t.text_secondary))
}

/// Deterministic avatar circle with initials, tinted from Rune's step-9 colour scales.
pub fn avatar_badge(name: &str, size: f32) -> El {
    let initials: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let initials = if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    };
    let mut hash: u32 = 2166136261;
    for b in name.bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    const SCALES: [&str; 8] = [
        "cobalt", "mint", "lilac", "coral", "amber", "blue", "apple", "ember",
    ];
    let bg = rune_theme_opencode::scale(SCALES[(hash as usize) % SCALES.len()], true, 9);
    row()
        .size(size, size)
        .radius(size * 0.5)
        .center()
        .fill(bg)
        .child(
            text(initials)
                .font(TextStyle::new((size * 0.42).max(7.5), 600.0).tracking(0.2))
                .color(Color::WHITE),
        )
}

/// Rune's segmented control track: a layer_01 well with a hairline, 2px inset for segments.
pub fn segmented_track(t: &GitTheme, key: impl Into<String>) -> El {
    let c = &kit(t.dark).c;
    row()
        .key(key)
        .h(24.0)
        .padding(2.0)
        .gap(2.0)
        .radius(RADIUS)
        .fill(if t.dark { c.layer_01 } else { c.layer_02 })
        .border(1.0, t.border_muted)
}

/// One segment of segmented_track: the chosen one lifts to bg_base with a 0.5px ring.
pub fn segment(t: &GitTheme, key: impl Into<String>, label: impl Into<String>, active: bool) -> El {
    let mut seg = row()
        .key(key)
        .h_full()
        .px(9.0)
        .center()
        .radius(RADIUS_SM)
        .cursor(Cursor::Pointer)
        .hover_motion(HOVER_IN, HOVER_OUT)
        .child(
            text(label)
                .font(if active { FONT_UI_MEDIUM } else { FONT_UI })
                .color(if active { t.text } else { t.text_secondary })
                .group_color(t.text),
        )
        .hover_group();
    if active {
        seg = seg.fill(t.raised_bg).box_shadow(rune::Shadow {
            spread: 0.5,
            color: t.border_contrast,
            ..Default::default()
        });
    } else {
        seg = seg.hover_fill(t.hover_overlay);
    }
    seg
}

/// A repository path as GitHub Desktop's path labels draw it: the directory in a quieter ink,
/// the file name in name_ink at name_weight, cut from the front ("…/src/diff_view.rs") so the
/// file name always survives, in one text so no gap opens between the two.
pub fn path_text(path: &str, dir_ink: Color, name_ink: Color, name_weight: f32) -> El {
    let cut = path.rfind('/').map_or(0, |i| i + 1);
    let mut dir = rune::Span::new(0, cut);
    dir.color = Some(dir_ink);
    let mut name = rune::Span::new(cut, path.len());
    name.color = Some(name_ink);
    name.weight = Some(name_weight);
    text(path.to_string())
        .font(FONT_UI)
        .color(name_ink)
        .spans(vec![dir, name])
        .truncate_head()
        .min_w(0.0)
}

/// The sidebar's right hairline, laid over the sidebar's own content (whose fills would cover a
/// border) and reaching up over the tab bar, so it continues the toolbar's repository divider in
/// one straight line from the toolbar to the window's bottom edge.
pub fn sidebar_divider(t: &GitTheme) -> El {
    el().key("sidebar-divider")
        .pin(None, Some(-TAB_BAR_HEIGHT), Some(0.0), Some(0.0))
        .w(1.0)
        .fill(t.border)
}

/// Crisp 1px vertical hairline.
pub fn v_divider(t: &GitTheme) -> El {
    el().w(1.0).h_full().fill(t.border)
}
