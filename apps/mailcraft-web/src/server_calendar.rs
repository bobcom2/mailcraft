// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The calendar on the account's server, in the browser (Hestia build): when the page offers
//! `window.mailcraftCalendar(request)`, a function taking the request as JSON text and answering a
//! promise of JSON text, that is the window's [`Services::server_calendar`]
//! (`mailcraft_ui_egui::server_calendar` says what is asked and why).

use mailcraft_ui_egui::Services;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

/// Most characters of an answer that are read.
const MAX_ANSWER: usize = 64 * 1024 * 1024;

/// Give the window the page's calendar, when the page has one.
pub(crate) fn install(services: &mut Services, ctx: &egui::Context) {
    let Some(window) = web_sys::window() else { return };
    let Ok(hook) = js_sys::Reflect::get(&window, &JsValue::from_str("mailcraftCalendar")) else { return };
    if !hook.is_function() {
        return;
    }
    let hook = js_sys::Function::from(hook);
    let ctx = ctx.clone();
    services.server_calendar = Some(Box::new(move |request: String| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (hook, ctx) = (hook.clone(), ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let _ = tx.send(ask(&hook, &request).await);
            ctx.request_repaint();
        });
        rx
    }));
}

async fn ask(hook: &js_sys::Function, request: &str) -> Result<String, String> {
    let failed = || "the server's calendar couldn't be reached".to_string();
    let promise = hook.call1(&JsValue::NULL, &JsValue::from_str(request)).map_err(|_| failed())?;
    let promise: js_sys::Promise = promise.dyn_into().map_err(|_| failed())?;
    let value = JsFuture::from(promise).await.map_err(|e| e.as_string().filter(|s| !s.is_empty() && s.len() <= 200).unwrap_or_else(failed))?;
    value.as_string().filter(|text| text.len() <= MAX_ANSWER).ok_or_else(failed)
}
