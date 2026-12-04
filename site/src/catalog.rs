//! The catalog as `catalog.py` writes it (`RUNE_RECIPES_CATALOG`): the same file the static page
//! is written from, compiled in.

use serde::Deserialize;

#[derive(Deserialize)]
pub struct Catalog {
    pub site: Site,
    pub apps: Vec<App>,
}

#[derive(Deserialize)]
pub struct Site {
    /// The header's name.
    pub name: String,
    /// The document's title.
    pub title: String,
    pub repo: String,
    /// The header's sentence, in the author's words, with `[label](url)` links.
    pub intro: String,
    pub author: Author,
}

/// Whose shelf it is: his name, X handle, links, and his picture beside the page.
#[derive(Deserialize)]
pub struct Author {
    pub name: String,
    pub handle: String,
    pub x: String,
    pub youtube: String,
    pub site: String,
    pub picture: String,
}

impl Site {
    /// The sentence without its links' URLs.
    pub fn intro_plain(&self) -> String {
        let mut out = String::with_capacity(self.intro.len());
        let mut rest = self.intro.as_str();
        while let Some(open) = rest.find('[') {
            let Some(mid) = rest[open..].find("](").map(|m| open + m) else { break };
            let Some(close) = rest[mid..].find(')').map(|c| mid + c) else { break };
            out.push_str(&rest[..open]);
            out.push_str(&rest[open + 1..mid]);
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        out
    }
}

#[derive(Deserialize)]
pub struct App {
    pub name: String,
    pub slug: String,
    pub tagline: String,
    pub description: String,
    /// The drawing beside its name (`icons::Icon::named`); `None` for the plain window.
    pub icon: Option<String>,
    /// As shown: "macOS", "Windows".
    pub platforms: Vec<String>,
    /// The app's folder on GitHub.
    pub source: String,
    pub download: Option<String>,
    pub shot: Option<Shot>,
    /// The app's own build for the browser, when it has one.
    pub live: Option<Live>,
}

/// A screenshot beside the page (`shots/<slug>.png`), with its size in pixels; a live app's
/// still, which may come in a dark version too.
#[derive(Deserialize)]
pub struct Shot {
    pub src: String,
    pub dark: Option<String>,
    pub width: u32,
    pub height: u32,
    pub alt: String,
}

/// Where a live app runs: its page, relative to the site (`howl/`).
#[derive(Deserialize)]
pub struct Live {
    pub path: String,
}