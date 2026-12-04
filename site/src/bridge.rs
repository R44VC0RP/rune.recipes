//! The page's hand-off to `boot.js` for live apps: `runeRecipes.open` runs an app's own build in
//! an iframe over its still's box (the image in the element whose id is the app's key: the mirror
//! makes keys ids), and `runeRecipes.close` removes it, which frees the app's wasm and GPU device.
//! Natively, nothing.

#[cfg(target_arch = "wasm32")]
mod js {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch, js_namespace = runeRecipes, js_name = open)]
        pub fn open(path: &str, key: &str, title: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(catch, js_namespace = runeRecipes, js_name = close)]
        pub fn close() -> Result<(), JsValue>;
    }
}

/// Runs the app at `path` (`howl/`) over the still in the element keyed `key`.
pub fn open(path: &str, key: &str, title: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Err(error) = js::open(path, key, title) {
        web_sys_log(&error);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (path, key, title);
}

pub fn close() {
    #[cfg(target_arch = "wasm32")]
    if let Err(error) = js::close() {
        web_sys_log(&error);
    }
}

#[cfg(target_arch = "wasm32")]
fn web_sys_log(error: &wasm_bindgen::JsValue) {
    crate::log_error(&format!("rune.recipes: live app: {error:?}"));
}
