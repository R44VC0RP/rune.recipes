//! Line glyphs for the app's own navigation and actions. They are geometric, 16-point SVGs in
//! the same weight as rune-kit's built-in glyphs.

use rune::Icon;

/// Full-colour export of the shared studio-light SVG, decoded once without an
/// image library. Regenerate with scripts/make-icon.py --sidebar after edits.
pub fn brand() -> &'static rune::Pixels {
    static IMAGE: std::sync::OnceLock<rune::Pixels> = std::sync::OnceLock::new();
    IMAGE.get_or_init(|| {
        let rgba: &[u8; 128 * 128 * 4] = include_bytes!("../assets/glam-sidebar.rgba");
        let pixels = rune::Pixels::new();
        pixels.set(128, 128, rgba.to_vec());
        pixels
    })
}

pub static LAMP: Icon = Icon {
    name: "amaran-lamp",
    view: 16.0,
    body: r#"<path d="M5 9.5C5 7.57 6.34 6 8 6C9.66 6 11 7.57 11 9.5C11 10.64 10.45 11.35 9.9 12H6.1C5.55 11.35 5 10.64 5 9.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><path d="M6.4 13.1H9.6M7 14.6H9M8 3V1.8M3.2 5L2.4 4.2M12.8 5L13.6 4.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static DEVICES: Icon = Icon {
    name: "amaran-devices",
    view: 16.0,
    body: r#"<rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.3" stroke="currentColor" stroke-width="1.2"/><path d="M5 6.2H8.2M5 8.8H11M5 11.2H9.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static SCENES: Icon = Icon {
    name: "amaran-scenes",
    view: 16.0,
    body: r#"<rect x="2.4" y="4.2" width="9.2" height="9.2" rx="1.2" stroke="currentColor" stroke-width="1.2"/><path d="M5.2 2.6H12.2C13 2.6 13.6 3.2 13.6 4V11" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static GROUPS: Icon = Icon {
    name: "amaran-groups",
    view: 16.0,
    body: r#"<circle cx="5.6" cy="5.8" r="2.1" stroke="currentColor" stroke-width="1.2"/><circle cx="10.8" cy="6.5" r="1.7" stroke="currentColor" stroke-width="1.2"/><path d="M2.3 12.8C2.5 10.7 3.8 9.6 5.7 9.6C7.6 9.6 8.9 10.7 9.1 12.8M9.3 9.8C11.2 9.6 12.6 10.6 12.9 12.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static PRESETS: Icon = Icon {
    name: "amaran-presets",
    view: 16.0,
    body: r#"<path d="M3 4.2H13M3 8H13M3 11.8H13" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><circle cx="5.8" cy="4.2" r="1.4" fill="currentColor"/><circle cx="10.2" cy="8" r="1.4" fill="currentColor"/><circle cx="6.8" cy="11.8" r="1.4" fill="currentColor"/>"#,
};

pub static BOLT: Icon = Icon {
    name: "amaran-bolt",
    view: 16.0,
    body: r#"<path d="M8.7 1.9L3.7 9H7.2L6.5 14.1L12.3 6.8H8.7L8.7 1.9Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/>"#,
};

pub static WORKSPACE: Icon = Icon {
    name: "amaran-workspace",
    view: 16.0,
    body: r#"<rect x="2.2" y="2.6" width="11.6" height="10.8" rx="1.3" stroke="currentColor" stroke-width="1.2"/><path d="M2.2 6.2H13.8M6.2 6.2V13.4" stroke="currentColor" stroke-width="1.2"/>"#,
};

pub static SETTINGS: Icon = Icon {
    name: "amaran-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.2" stroke="currentColor" stroke-width="1.2"/><path d="M8 1.9V3.1M8 12.9V14.1M1.9 8H3.1M12.9 8H14.1M3.7 3.7L4.6 4.6M11.4 11.4L12.3 12.3M12.3 3.7L11.4 4.6M4.6 11.4L3.7 12.3" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static SDK: Icon = Icon {
    name: "amaran-sdk",
    view: 16.0,
    body: r#"<path d="M5.3 4.2L2.2 8L5.3 11.8M10.7 4.2L13.8 8L10.7 11.8M9.1 2.6L6.9 13.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static TRASH: Icon = Icon {
    name: "amaran-trash",
    view: 16.0,
    body: r#"<path d="M3 4.4H13M6.2 4.4V2.8H9.8V4.4M4.2 4.4L5 13.2H11L11.8 4.4M6.8 6.8V11M9.2 6.8V11" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static PLAY: Icon = Icon {
    name: "amaran-play",
    view: 16.0,
    body: r#"<path d="M5.4 3.4L12 8L5.4 12.6V3.4Z" fill="currentColor"/>"#,
};

pub static REFRESH: Icon = Icon {
    name: "amaran-refresh",
    view: 16.0,
    body: r#"<path d="M13 6.3C12.3 3.9 10.3 2.3 8 2.3C5.2 2.3 3 4.5 3 7.3C3 10.1 5.2 12.3 8 12.3C10.1 12.3 11.9 11 12.6 9.1" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><path d="M13.4 2.6V6.4H9.6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static CHEVRON: Icon = Icon {
    name: "amaran-chevron",
    view: 16.0,
    body: r#"<path d="M6 4L10 8L6 12" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static SEARCH: Icon = Icon {
    name: "amaran-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.2" stroke="currentColor" stroke-width="1.2"/><path d="M10.2 10.2L13.4 13.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static CHECK: Icon = Icon {
    name: "amaran-check",
    view: 16.0,
    body: r#"<path d="M3.4 8.2L6.4 11.2L12.6 4.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static WARNING: Icon = Icon {
    name: "amaran-warning",
    view: 16.0,
    body: r#"<path d="M8 2.3L14 13H2L8 2.3Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><path d="M8 6.2V9.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><circle cx="8" cy="11.2" r="0.7" fill="currentColor"/>"#,
};

pub static INFO: Icon = Icon {
    name: "amaran-info",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.2"/><path d="M8 7.2V11.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><circle cx="8" cy="4.8" r="0.75" fill="currentColor"/>"#,
};

pub static CLOSE: Icon = Icon {
    name: "amaran-close",
    view: 16.0,
    body: r#"<path d="M4.2 4.2L11.8 11.8M11.8 4.2L4.2 11.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};
