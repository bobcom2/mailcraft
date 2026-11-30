// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The organisation's address list, in the browser (Hestia build): People's Address Book and Check
//! Names, which the desktop asks an Exchange server for, are asked of the page that serves
//! MailCraft, for the mailboxes of its own server. When the page offers
//! `window.mailcraftDirectory(request)`, a function taking the request as JSON text
//! ([`mailcraft_model::sync::EwsResolveRequest`]) and answering a promise of the result as JSON
//! text ([`mailcraft_model::sync::EwsResolveResult`]), that is the window's
//! [`Services::ews_resolve`]. What comes back is read as the type says, or it is an error.

use mailcraft_model::sync::EwsResolveResult;
use mailcraft_ui_egui::Services;
use mailcraft_ui_egui::check_names::EwsResolveJob;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

/// Most characters of an answer that are read.
const MAX_ANSWER: usize = 16 * 1024 * 1024;

/// Give the window the page's address list, when the page has one.
pub(crate) fn install(services: &mut Services, ctx: &egui::Context) {
    let Some(window) = web_sys::window() else { return };
    let Ok(hook) = js_sys::Reflect::get(&window, &JsValue::from_str("mailcraftDirectory")) else { return };
    if !hook.is_function() {
        return;
    }
    let hook = js_sys::Function::from(hook);
    let ctx = ctx.clone();
    services.ews_resolve = Some(Box::new(move |job: EwsResolveJob| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (hook, ctx) = (hook.clone(), ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let account = job.request.account;
            let result = match ask(&hook, &job).await {
                Ok(result) => EwsResolveResult { account, ..result },
                Err(error) => EwsResolveResult { account, error: Some(error), ..Default::default() },
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        rx
    }));
}

async fn ask(hook: &js_sys::Function, job: &EwsResolveJob) -> Result<EwsResolveResult, String> {
    let failed = || "The address list couldn't be read".to_string();
    let request = serde_json::to_string(&job.request).map_err(|_| failed())?;
    let promise = hook.call1(&JsValue::NULL, &JsValue::from_str(&request)).map_err(|_| failed())?;
    let promise: js_sys::Promise = promise.dyn_into().map_err(|_| failed())?;
    let value = JsFuture::from(promise).await.map_err(|e| e.as_string().filter(|s| !s.is_empty() && s.len() <= 200).unwrap_or_else(failed))?;
    let text = value.as_string().filter(|text| text.len() <= MAX_ANSWER).ok_or_else(failed)?;
    serde_json::from_str::<EwsResolveResult>(&text).map_err(|_| failed())
}
