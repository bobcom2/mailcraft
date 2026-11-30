// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Share Folder (Hestia build): who a folder of the owner's mailbox is shared with on its server,
//! and sharing it. The window is drawn here; the server is the hosting page's to talk to. Opening
//! hands the page the folder (`window.mailcraftShareFolder(json)`), each change is asked of it
//! (`window.mailcraftShareAction(json)`), and what it knows comes back as
//! `window.mailcraftShareState`, a JSON text read every frame the dialog is drawn:
//!
//! `{"status": "loading" | "ready" | "busy" | "error", "domain"?: string,
//!   "shares"?: [{"address": string, "access": "read" | "manage"}],
//!   "message"?: string, "bad"?: bool}`
//!
//! `error` is something the dialog can't get past (not the owner's own mailbox, the Inbox, a
//! folder the server hasn't got); `message` with `bad` is what the last change failed with.

use egui::{Ui, vec2};
use serde_json::{Value, json};

use crate::theme::Tokens;
use crate::widgets::primary_button;

/// Most characters of the address box.
const ADDRESS_MAX: usize = 320;
/// Most shares listed, whatever the page says.
const SHARES_MAX: usize = 200;

/// The dialog's state: what the page is told of the folder, and what is being typed.
#[derive(Clone, Debug, PartialEq)]
pub struct ShareFolder {
    /// The folder, as the owner reads it ("Projects › 2026").
    place: String,
    address: String,
    manage: bool,
}

impl ShareFolder {
    /// Open it on a folder: `detail` is what the page is handed. An error when the page shares
    /// no folders.
    pub fn open(place: String, detail: &str) -> Result<ShareFolder, String> {
        host::call("mailcraftShareFolder", detail)?;
        Ok(ShareFolder { place, address: String::new(), manage: false })
    }

    /// The name `ui.inspect` reports.
    pub fn name(&self) -> &'static str {
        "shareFolder"
    }

    /// The dialog's body. Answers whether it is to close. `enter` is the frame's Enter.
    pub fn ui(&mut self, ui: &mut Ui, t: &Tokens, enter: bool) -> bool {
        let state = host::state();
        let status = state.get("status").and_then(Value::as_str).unwrap_or("loading").to_string();
        let message = state.get("message").and_then(Value::as_str).unwrap_or_default().to_string();
        let bad = state.get("bad").and_then(Value::as_bool).unwrap_or(false);
        let domain = state.get("domain").and_then(Value::as_str).unwrap_or_default().to_string();
        let mut close = false;

        ui.label(egui::RichText::new(self.place.as_str()).strong());
        if status == "error" {
            ui.label(egui::RichText::new(if message.is_empty() { "This folder can't be shared." } else { message.as_str() }).color(t.red));
            crate::dialogs::button_row(ui, |ui| close = ui.add(egui::Button::new("Close").min_size(vec2(72.0, 26.0))).clicked());
            return close || enter;
        }
        if status == "loading" {
            ui.label(egui::RichText::new("Asking the server who it is shared with…").color(t.text_dim));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            crate::dialogs::button_row(ui, |ui| close = ui.add(egui::Button::new("Close").min_size(vec2(72.0, 26.0))).clicked());
            return close;
        }
        let busy = status == "busy";
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        }

        // Who has it now: what they may do, changed with a click, and taking it back
        ui.label(egui::RichText::new("Shared with").color(t.text_dim));
        let shares: Vec<(String, bool)> = state
            .get("shares")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .take(SHARES_MAX)
                    .filter_map(|s| {
                        let address = s.get("address")?.as_str()?.chars().filter(|c| !c.is_control()).take(ADDRESS_MAX).collect::<String>();
                        Some((address, s.get("access").and_then(Value::as_str) == Some("manage")))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut change: Option<(String, &'static str)> = None;
        if shares.is_empty() {
            ui.label("Nobody yet.");
        }
        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
            for (address, manage) in &shares {
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        if ui.add(egui::Button::new("Remove").min_size(vec2(64.0, 22.0))).clicked() {
                            change = Some((address.clone(), "none"));
                        }
                        if ui.selectable_label(!*manage, "Read only").clicked() && *manage {
                            change = Some((address.clone(), "read"));
                        }
                        if ui.selectable_label(*manage, "Read and manage").clicked() && !*manage {
                            change = Some((address.clone(), "manage"));
                        }
                    });
                    ui.label(address.as_str());
                });
            }
        });

        ui.separator();
        // Someone new
        ui.label(egui::RichText::new("Share it with").color(t.text_dim));
        let hint = if domain.is_empty() { "Their address".to_string() } else { format!("A mailbox at {domain}") };
        let resp = ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(&mut self.address).hint_text(hint).char_limit(ADDRESS_MAX).desired_width(f32::INFINITY),
        );
        let resp = crate::text_menu::field(resp);
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.manage, false, "Read only");
            ui.radio_value(&mut self.manage, true, "Read and manage (mark, file, move and delete its mail)");
        });
        if !message.is_empty() {
            ui.label(egui::RichText::new(message.as_str()).color(if bad { t.red } else { t.green }));
        }
        let typed = !self.address.trim().is_empty();
        let mut share = false;
        ui.add_space(4.0);
        crate::dialogs::button_row(ui, |ui| {
            close = ui.add(egui::Button::new("Close").min_size(vec2(72.0, 26.0))).clicked();
            share = primary_button(ui, if busy { "Sharing…" } else { "Share" }, typed && !busy).clicked();
        });
        if (share || (enter && typed && !busy && (resp.has_focus() || resp.lost_focus()))) && change.is_none() {
            change = Some((self.address.trim().to_string(), if self.manage { "manage" } else { "read" }));
            self.address.clear();
        }
        if let Some((address, access)) = change {
            // (A page that can't be asked says so in its state; nothing to say here.)
            let _ = host::call("mailcraftShareAction", &json!({"address": address, "access": access}).to_string());
        }
        close
    }
}

/// The hosting page's side of the dialog.
#[cfg(target_arch = "wasm32")]
mod host {
    use serde_json::{Value, json};

    /// Call the page's function `name` with one text.
    pub fn call(name: &str, text: &str) -> Result<(), String> {
        let global = js_sys::global();
        let hook = js_sys::Reflect::get(&global, &name.into()).map_err(|_| "This page can't share folders".to_string())?;
        if !hook.is_function() {
            return Err("Folders are shared in the server's control panel here".into());
        }
        js_sys::Function::from(hook).call1(&global, &text.into()).map(|_| ()).map_err(|_| "The folder couldn't be shared".to_string())
    }

    /// What the page knows now; `loading` when it says nothing that reads.
    pub fn state() -> Value {
        js_sys::Reflect::get(&js_sys::global(), &"mailcraftShareState".into())
            .ok()
            .and_then(|v| v.as_string())
            .filter(|text| text.len() <= 256 * 1024)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"status": "loading"}))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod host {
    use serde_json::{Value, json};

    pub fn call(_name: &str, _text: &str) -> Result<(), String> {
        Err("Folders are shared from MailCraft in the browser, on a server that offers it".into())
    }

    pub fn state() -> Value {
        json!({"status": "error", "message": "Folders are shared from MailCraft in the browser, on a server that offers it"})
    }
}
