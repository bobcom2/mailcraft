// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Pictures on the web, in the browser (Hestia build). A page can't fetch a picture from another
//! site and read its bytes (the browser's same-origin rule), so the page that serves MailCraft
//! fetches it through its own server: when it offers `window.mailcraftPicture(url)`, a function
//! answering a promise of the picture's bytes (an `ArrayBuffer`), that is the window's
//! [`Services::pictures`], and a message's pictures are offered as on the desktop. Where the
//! address leads is the server's to check; what comes back is held to the same size here.

use mailcraft_ui_egui::Services;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

/// Most bytes taken for one picture, as on the desktop (`mailcraft_net::pictures::MAX_BYTES`).
const MAX_BYTES: u32 = 8 * 1024 * 1024;

/// Give the window the page's picture fetcher, when the page has one.
pub(crate) fn install(services: &mut Services, ctx: &egui::Context) {
    let Some(window) = web_sys::window() else { return };
    let Ok(hook) = js_sys::Reflect::get(&window, &JsValue::from_str("mailcraftPicture")) else { return };
    if !hook.is_function() {
        return;
    }
    let hook = js_sys::Function::from(hook);
    let ctx = ctx.clone();
    services.pictures = Some(Box::new(move |url: String| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (hook, ctx) = (hook.clone(), ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let _ = tx.send(fetch(&hook, &url).await);
            ctx.request_repaint();
        });
        rx
    }));
}

async fn fetch(hook: &js_sys::Function, url: &str) -> Result<Vec<u8>, String> {
    let failed = || "the picture couldn't be downloaded".to_string();
    let promise = hook.call1(&JsValue::NULL, &JsValue::from_str(url)).map_err(|_| failed())?;
    let promise: js_sys::Promise = promise.dyn_into().map_err(|_| failed())?;
    let value = JsFuture::from(promise).await.map_err(|e| e.as_string().filter(|s| !s.is_empty() && s.len() <= 200).unwrap_or_else(failed))?;
    if !value.is_instance_of::<js_sys::ArrayBuffer>() {
        return Err(failed());
    }
    let bytes = js_sys::Uint8Array::new(&value);
    if bytes.length() == 0 {
        return Err(failed());
    }
    if bytes.length() > MAX_BYTES {
        return Err("the picture is too large".into());
    }
    Ok(bytes.to_vec())
}
