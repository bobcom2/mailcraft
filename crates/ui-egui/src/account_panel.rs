// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The account panel (Hestia build): what a click on the account's picture in the title bar
//! opens. Whose mailbox is in view, with its organisation's name and Sign out; Open another
//! mailbox; and the other mailboxes of the window, each a click away.
//!
//! Signing out and adding a mailbox are the hosting page's: it signed the owner in, and holds what
//! the mailboxes are opened with. Sign out is offered when the page has `window.mailcraftSignOut()`.
//!
//! - **Open another mailbox**, when the page has `window.mailcraftOpenMailbox(json)`: a mailbox
//!   somebody shared with the owner, by its address alone; what the page makes of it comes back
//!   as `window.mailcraftMailboxState`.
//! - **Sign in with a different account**, when it has `window.mailcraftSignInAnother(json)`:
//!   another mailbox, by its address and its own password, which go to the page and are never
//!   kept here; what comes of it is `window.mailcraftSignInState`.
//!
//! Where the page has `window.mailcraftSignInForm()`, Sign in with a different account is the
//! page's own form in place of the dialog here (a browser's password manager fills in a form of
//! the page, never a field drawn on the canvas): the window waits for `mailcraftSignInState` to
//! say `ok`, or `closed` when the owner gave up ([`poll`]).
//!
//! The page signs in one account at a time: signing in to a different one, or switching to one
//! signed in to before, is the page coming back as that account. Those others are listed from
//! `window.mailcraftSessions` (`{"list": [{"email": string, "name": string}]}`), and a click on
//! one calls `window.mailcraftSwitch(address)`.
//!
//! Each state is a JSON text:
//!
//! `{"status": "idle" | "busy" | "ok" | "error", "message"?: string, "email"?: string, "session"?: string, "name"?: string}`
//!
//! `ok` names the mailbox, the address of its JMAP session and what to call it: it is added as an
//! account, which the page then holds the credential of.

use std::cell::Cell;

use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use mailcraft_model::{Account, FolderKind, Id};
use serde_json::{Value, json};

use crate::MailApp;
use crate::theme::{Tokens, regular, semibold};

/// How wide the panel is.
const WIDTH: f32 = 330.0;
/// Most mailboxes listed.
const MOST: usize = 200;
/// Most characters of an address or a password that are typed.
const FIELD_MAX: usize = 320;

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
    /// The page's own sign-in form is up: what comes of it is waited for.
    static AWAITING: Cell<bool> = const { Cell::new(false) };
}

/// While the page's own sign-in form is up: take in the mailbox it signed in to, or stop waiting
/// when the owner closed it. Called every frame.
pub(crate) fn poll(app: &mut MailApp, ctx: &egui::Context) {
    if !AWAITING.with(Cell::get) {
        return;
    }
    let state = host::state("mailcraftSignInState");
    let text = |key: &str| state.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    match text("status").as_str() {
        "ok" if !text("email").is_empty() && !text("session").is_empty() => {
            AWAITING.with(|waiting| waiting.set(false));
            let _ = host::call("mailcraftSignInAnother", "");
            opened(app, &text("email"), &text("session"), &text("name"));
        }
        "closed" => AWAITING.with(|waiting| waiting.set(false)),
        _ => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
    }
}

/// Open the panel, or close it.
pub(crate) fn toggle() {
    OPEN.with(|open| open.set(!open.get()));
}

fn close() {
    OPEN.with(|open| open.set(false));
}

/// Whether the hosting page offers the panel anything: without it, the picture opens File › Info
/// as it always did.
pub(crate) fn offered() -> bool {
    host::has("mailcraftSignOut") || host::has("mailcraftOpenMailbox") || host::has("mailcraftSignInAnother")
}

/// The name a mailbox goes by in the panel: its owner's, else what the account is called.
fn title(a: &Account) -> String {
    let name = if a.display_name.trim().is_empty() { a.name.trim() } else { a.display_name.trim() };
    if name.is_empty() { a.email.clone() } else { name.to_string() }
}

/// The folder a mailbox is gone to: its Inbox when its server has one (or it has no server), else
/// the first folder its server has.
fn first_folder(app: &MailApp, account: Id) -> Option<Id> {
    let mb = &app.session.mailbox;
    let inbox = mb.folder_of_kind(account, FolderKind::Inbox);
    let on_server = |id: &Id| mb.folder(*id).is_some_and(|f| f.server.is_some());
    let any_on_server = mb.folders.iter().any(|f| f.account == account && f.server.is_some());
    match inbox {
        Some(id) if on_server(&id) || !any_on_server => Some(id),
        _ => mb.folders.iter().find(|f| f.account == account && f.server.is_some() && f.parent.is_none()).map(|f| f.id).or(inbox),
    }
}

fn link(ui: &mut Ui, t: &Tokens, text: &str) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(regular(12.5)).color(t.accent).underline()).selectable(false).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Draw the panel under `anchor` (the account's picture), while it is open.
pub(crate) fn show(app: &mut MailApp, ctx: &egui::Context, anchor: Rect) {
    if !OPEN.with(Cell::get) {
        return;
    }
    let t = Tokens::get(ctx);
    let me = app.session.mailbox.folder(app.session.view.folder).and_then(|f| app.session.mailbox.account(f.account)).or(app.session.mailbox.default_account()).cloned();
    let others: Vec<Account> =
        app.session.mailbox.accounts_in_order().into_iter().filter(|a| Some(a.id) != me.as_ref().map(|m| m.id)).take(MOST).cloned().collect();
    let mut go_to: Option<Id> = None;
    // The other accounts signed in on the page: not mailboxes of this window, but a click away
    let signed_in: Vec<(String, String)> = host::state("mailcraftSessions")
        .get("list")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(MOST)
                .filter_map(|s| {
                    let clean = |key: &str| s.get(key).and_then(Value::as_str).map(|t| t.chars().filter(|c| !c.is_control()).take(FIELD_MAX).collect::<String>());
                    let email = clean("email").filter(|e| e.contains('@'))?;
                    Some((clean("name").filter(|n| !n.trim().is_empty()).unwrap_or_else(|| email.clone()), email))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut switch_to: Option<String> = None;
    let mut sign_out = false;
    let mut open_another = false;
    let mut sign_in_another = false;
    let screen = ctx.content_rect();
    let at = pos2((anchor.max.x - WIDTH).max(screen.min.x + 8.0), anchor.max.y + 6.0);
    let area = egui::Area::new(egui::Id::new("accountPanel")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(t.menu).stroke(Stroke::new(1.0, t.border_strong)).inner_margin(14.0).show(ui, |ui| {
            ui.set_width(WIDTH - 28.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            // Whose organisation, and the way out
            let organisation = me.as_ref().and_then(|a| a.email.rsplit_once('@')).map(|(_, domain)| domain.to_string()).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(egui::RichText::new(organisation).font(regular(12.5)).color(t.text_dim)).selectable(false).truncate());
                if host::has("mailcraftSignOut") {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        sign_out = link(ui, &t, "Sign out").clicked();
                    });
                }
            });
            ui.add_space(6.0);
            // The mailbox in view
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
                let address = me.as_ref().map(Account::address).unwrap_or_default();
                crate::widgets::avatar(ui, r.center(), 29.0, &address);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 3.0);
                    ui.add_space(4.0);
                    let name = me.as_ref().map(title).unwrap_or_else(|| "No mailbox yet".to_string());
                    ui.add(egui::Label::new(egui::RichText::new(name).font(semibold(15.0)).color(t.text)).selectable(false).truncate());
                    if let Some(a) = &me {
                        ui.add(egui::Label::new(egui::RichText::new(a.email.as_str()).font(regular(12.5)).color(t.text_dim)).truncate());
                    }
                    if host::has("mailcraftOpenMailbox") {
                        open_another = link(ui, &t, "Open another mailbox").clicked();
                    }
                });
            });
            // The others, each a click away
            if !others.is_empty() {
                ui.add_space(6.0);
                ui.separator();
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
                    for a in &others {
                        let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.hovered() {
                            ui.painter().rect_filled(row, 4.0, t.accent_soft);
                        }
                        crate::widgets::avatar(ui, pos2(row.min.x + 22.0, row.center().y), 15.0, &a.address());
                        let text_x = row.min.x + 48.0;
                        let room = (row.max.x - text_x - 6.0).max(0.0);
                        crate::theme::paint_clipped(ui.painter(), pos2(text_x, row.center().y - 8.0), room, &title(a), semibold(12.5), t.text);
                        crate::theme::paint_clipped(ui.painter(), pos2(text_x, row.center().y + 8.0), room, &a.email, regular(11.5), t.text_dim);
                        if resp.clicked() {
                            go_to = first_folder(app, a.id);
                        }
                    }
                });
            }
            // The other accounts signed in: the page comes back as the one clicked
            if !signed_in.is_empty() {
                ui.add_space(if others.is_empty() { 6.0 } else { 2.0 });
                ui.separator();
                for (name, email) in &signed_in {
                    let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Switch to this account");
                    if resp.hovered() {
                        ui.painter().rect_filled(row, 4.0, t.accent_soft);
                    }
                    let address = mailcraft_model::Address::new(if name == email { String::new() } else { name.clone() }, email.clone());
                    crate::widgets::avatar(ui, pos2(row.min.x + 22.0, row.center().y), 15.0, &address);
                    let text_x = row.min.x + 48.0;
                    let room = (row.max.x - text_x - 6.0).max(0.0);
                    if name == email {
                        crate::theme::paint_clipped(ui.painter(), pos2(text_x, row.center().y), room, email, semibold(12.5), t.text);
                    } else {
                        crate::theme::paint_clipped(ui.painter(), pos2(text_x, row.center().y - 8.0), room, name, semibold(12.5), t.text);
                        crate::theme::paint_clipped(ui.painter(), pos2(text_x, row.center().y + 8.0), room, email, regular(11.5), t.text_dim);
                    }
                    if resp.clicked() {
                        switch_to = Some(email.clone());
                    }
                }
            }
            // One more, with its own address and password
            if host::has("mailcraftSignInAnother") {
                if others.is_empty() && signed_in.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                }
                let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    ui.painter().rect_filled(row, 4.0, t.accent_soft);
                }
                let centre = pos2(row.min.x + 22.0, row.center().y);
                ui.painter().circle_stroke(centre, 15.0, Stroke::new(1.0, t.text_dim));
                ui.painter().text(centre, egui::Align2::CENTER_CENTER, "+", semibold(16.0), t.text_dim);
                let room = (row.max.x - row.min.x - 54.0).max(0.0);
                crate::theme::paint_clipped(ui.painter(), pos2(row.min.x + 48.0, row.center().y), room, "Sign in with a different account", regular(12.5), t.text);
                sign_in_another = resp.clicked();
            }
        });
    });
    // A click anywhere else, or Escape, puts it away
    let panel = area.response.rect;
    let elsewhere = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !panel.contains(p) && !anchor.contains(p)));
    // (Escape through the key gate: the main window's, as for Advanced Search, or the panel's own
    // once it was clicked in)
    let escape = crate::keys::take_escape_any(ctx, crate::keys::main_layer()) || crate::keys::take_escape_any(ctx, area.response.layer_id);
    if elsewhere || escape {
        close();
    }
    if let Some(address) = switch_to {
        close();
        let _ = host::call("mailcraftSwitch", &address);
    }
    if let Some(folder) = go_to {
        close();
        let _ = app.run("folder.select", json!({"id": folder}));
    }
    for (asked, with_password) in [(open_another, false), (sign_in_another, true)] {
        if asked && with_password && host::has("mailcraftSignInForm") {
            // The page's own form, which a password manager can fill in
            close();
            if host::call("mailcraftSignInForm", "").is_ok() {
                AWAITING.with(|waiting| waiting.set(true));
            }
            continue;
        }
        if asked {
            close();
            let dialog = OpenMailbox { with_password, ..Default::default() };
            // (What an earlier try left is forgotten.)
            let _ = host::call(dialog.hook(), "");
            app.set_dialog(Some(crate::dialogs::Dialog::OpenMailbox(dialog)));
        }
    }
    if sign_out {
        close();
        let _ = host::call("mailcraftSignOut", "");
    }
}

/// Open another mailbox (one shared with the owner: its address) or Sign in with a different
/// account (an address and its password): what is typed, until the page has taken it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenMailbox {
    /// Sign in with a different account.
    with_password: bool,
    email: String,
    password: String,
}

/// What the dialog came to this frame.
pub(crate) enum Outcome {
    Open,
    Close,
    /// The page opened it: the mailbox's address, the address of its JMAP session, and what to
    /// call it.
    Opened { email: String, session: String, name: String },
}

impl OpenMailbox {
    /// The name `ui.inspect` reports.
    pub fn name(&self) -> &'static str {
        if self.with_password { "signInAnother" } else { "openMailbox" }
    }

    /// What the dialog is called.
    pub(crate) fn title(&self) -> &'static str {
        if self.with_password { "Sign In with a Different Account" } else { "Open Another Mailbox" }
    }

    /// The page's function it asks, and where the page says what came of it.
    fn hook(&self) -> &'static str {
        if self.with_password { "mailcraftSignInAnother" } else { "mailcraftOpenMailbox" }
    }

    fn state(&self) -> &'static str {
        if self.with_password { "mailcraftSignInState" } else { "mailcraftMailboxState" }
    }

    /// The dialog's body. `enter` is the frame's Enter.
    pub(crate) fn ui(&mut self, ui: &mut Ui, t: &Tokens, enter: bool) -> Outcome {
        let state = host::state(self.state());
        let status = state.get("status").and_then(Value::as_str).unwrap_or("idle").to_string();
        let text = |key: &str| state.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        if status == "ok" && !text("email").is_empty() && !text("session").is_empty() {
            self.password.clear();
            return Outcome::Opened { email: text("email"), session: text("session"), name: text("name") };
        }
        let busy = status == "busy";
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        }
        let about = if self.with_password {
            "Another mailbox on this mail server, with its own password. It is added to this window."
        } else {
            "A mailbox you were given access to. Type its address."
        };
        ui.label(egui::RichText::new(about).color(t.text_dim));
        let address =
            ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.email).hint_text("Email address").char_limit(FIELD_MAX).desired_width(f32::INFINITY));
        let address = crate::text_menu::field(address);
        if self.email.is_empty() && self.password.is_empty() && status == "idle" {
            crate::text_menu::hold(&address);
        }
        if self.with_password {
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.password).password(true).hint_text("Password").char_limit(FIELD_MAX).desired_width(f32::INFINITY),
            );
        }
        if status == "error" {
            let message = text("message");
            ui.label(egui::RichText::new(if message.is_empty() { "The mailbox couldn't be opened." } else { message.as_str() }).color(t.red));
        }
        let ready = !busy && !self.email.trim().is_empty() && (!self.with_password || (self.email.contains('@') && !self.password.is_empty()));
        let label = match (busy, self.with_password) {
            (true, true) => "Signing in…",
            (true, false) => "Opening…",
            (false, true) => "Sign in",
            (false, false) => "Open",
        };
        let (ok, cancel) = crate::dialogs::buttons(ui, label, ready);
        if cancel {
            self.password.clear();
            return Outcome::Close;
        }
        if (ok || enter) && ready {
            let asked = if self.with_password {
                json!({"email": self.email.trim(), "password": self.password})
            } else {
                json!({"email": self.email.trim()})
            }
            .to_string();
            if host::call(self.hook(), &asked).is_err() {
                return Outcome::Close;
            }
        }
        Outcome::Open
    }
}

/// Add the mailbox the page opened as an account of the window (when it isn't one already), and
/// go to it.
pub(crate) fn opened(app: &mut MailApp, email: &str, session: &str, name: &str) {
    let name = if name.trim().is_empty() { email } else { name.trim() };
    let here = |app: &MailApp| {
        app.session.mailbox.accounts.iter().find(|a| a.email.trim().eq_ignore_ascii_case(email.trim()) && a.jmap.as_ref().is_some_and(|j| j.session == session)).map(|a| a.id)
    };
    if here(app).is_none() {
        if let Err(e) = app.execute("account.add", json!({"email": email, "name": name, "kind": "jmap", "jmap": {"session": session, "bearer": false}})) {
            app.status(e);
            return;
        }
    }
    if let Some(folder) = here(app).and_then(|account| first_folder(app, account)) {
        let _ = app.run("folder.select", json!({"id": folder}));
    }
    let _ = app.run("ui.sync", json!({}));
}

/// Whether the hosting page says accounts of other mail servers are not to be added here: its
/// administrator's choice (`window.mailcraftPolicy`, a JSON text `{"personalAccounts": false}`).
/// The mailboxes of the page's own server are not Add Account's to add, and are never meant.
pub(crate) fn personal_accounts_off() -> bool {
    host::state("mailcraftPolicy").get("personalAccounts").and_then(Value::as_bool) == Some(false)
}

/// Add Account as the hosting page does it, where it does (`window.mailcraftAddAccount()`: a
/// form of the page, for an account its server relays). `false` where the page has none.
pub(crate) fn add_account_on_page() -> bool {
    host::has("mailcraftAddAccount") && host::call("mailcraftAddAccount", "").is_ok()
}

/// Whether `account` is one the hosting page's server relays, which the page takes out again.
pub(crate) fn relayed(account: &Account) -> bool {
    host::has("mailcraftRemoveAccount") && account.jmap.as_ref().is_some_and(|jmap| jmap.session.contains("/jmap/relay/"))
}

/// Ask the hosting page to take a relayed account out (it comes back without it).
pub(crate) fn remove_on_page(address: &str) {
    let _ = host::call("mailcraftRemoveAccount", address);
}

/// The hosting page's side of the panel.
#[cfg(target_arch = "wasm32")]
mod host {
    use serde_json::{Value, json};

    /// Whether the page has a function `name`.
    pub fn has(name: &str) -> bool {
        js_sys::Reflect::get(&js_sys::global(), &name.into()).is_ok_and(|hook| hook.is_function())
    }

    /// Call the page's function `name` with one text.
    pub fn call(name: &str, text: &str) -> Result<(), String> {
        let global = js_sys::global();
        let hook = js_sys::Reflect::get(&global, &name.into()).map_err(|_| "This page can't do that".to_string())?;
        if !hook.is_function() {
            return Err("This page can't do that".into());
        }
        js_sys::Function::from(hook).call1(&global, &text.into()).map(|_| ()).map_err(|_| "It couldn't be done".to_string())
    }

    /// What the page says under `name` now; `idle` when it says nothing that reads.
    pub fn state(name: &str) -> Value {
        js_sys::Reflect::get(&js_sys::global(), &name.into())
            .ok()
            .and_then(|v| v.as_string())
            .filter(|text| text.len() <= 16 * 1024)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"status": "idle"}))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod host {
    use serde_json::{Value, json};

    pub fn has(_name: &str) -> bool {
        false
    }

    pub fn call(_name: &str, _text: &str) -> Result<(), String> {
        Err("This is offered in the browser, on a server that has it".into())
    }

    pub fn state(_name: &str) -> Value {
        json!({"status": "idle"})
    }
}
