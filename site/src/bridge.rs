//! The page's hand-off to `boot.js` for live apps. On a wide page `boot.js` runs each live app by
//! itself as its still nears the viewport: the app's own build in an iframe over its still's box
//! (the image in the element whose id is the app's key: the mirror makes keys ids), released again
//! far off screen. Where it doesn't (reduced data), pressing a still asks for that app now:
//! `runeRecipes.open`. Natively, nothing.

#[cfg(target_arch = "wasm32")]
mod js {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch, js_namespace = runeRecipes, js_name = open)]
        pub fn open(path: &str, key: &str, title: &str) -> Result<(), JsValue>;
    }
}

/// Runs the app at `path` (`howl/`) over the still in the element keyed `key`.
pub fn open(path: &str, key: &str, title: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Err(error) = js::open(path, key, title) {
        crate::log_error(&format!("rune.recipes: live app: {error:?}"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (path, key, title);
}
