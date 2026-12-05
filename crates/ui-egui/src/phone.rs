//! The phone layout: a window narrower than [`MAX_WIDTH`] shows one screen at a time instead of
//! the panes side by side. Mail goes Folders → Messages → Message, each with a slim bar over it
//! and Back; a message being written takes the whole screen; the modules are a bar at the foot.
//! Calendar, People and Tasks keep their own views under a slim bar.

use egui::{Align, Layout, Rect, RichText, Sense, Ui, vec2};
use serde_json::json;

use crate::MailApp;
use crate::theme::{Tokens, regular, semibold};
use mailcraft_engine::Module;

/// The widest window, in points, that is laid out as a phone.
pub(crate) const MAX_WIDTH: f32 = 700.0;

/// Whether the window is narrow enough for the phone layout.
pub(crate) fn active(ctx: &egui::Context) -> bool {
    ctx.content_rect().width() < MAX_WIDTH
}

/// The smallest row a finger hits reliably, in points.
const TOUCH: f32 = 44.0;

/// Whether this frame is laid out as a phone, for what has no context at hand ([`rows`]).
static ROOMY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Notes, at the start of each frame, whether it is laid out as a phone.
pub(crate) fn note(ctx: &egui::Context) {
    ROOMY.store(active(ctx), std::sync::atomic::Ordering::Relaxed);
}

/// A list row's height: `desktop`, or tall enough for a finger on a phone.
pub(crate) fn rows(desktop: f32) -> f32 {
    if ROOMY.load(std::sync::atomic::Ordering::Relaxed) { desktop.max(TOUCH) } else { desktop }
}

/// Which of Mail's screens is in front.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Screen {
    Folders,
    #[default]
    List,
    Message,
}

/// What the phone layout keeps between frames.
#[derive(Default)]
pub(crate) struct Phone {
    pub(crate) screen: Screen,
    /// The search box is open over the list.
    searching: bool,
    /// The folder in view when the Folders screen was last drawn: another one chosen there goes
    /// back to the list.
    folder: Option<u64>,
    /// People and Tasks: the contact or task tapped is shown instead of the list.
    pub(crate) detail: bool,
}

const BAR_H: f32 = 48.0;
const TAB_H: f32 = 56.0;
const ICON: f32 = 22.0;

/// The whole window, in the phone layout (the bars above the status line are drawn already).
pub(crate) fn show(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let module = app.session.view.module;
    // A message being written takes the whole screen, over the tabs too.
    let composing = crate::windows::compose_window::pane_compose(app).is_some_and(|c| app.session.compose_id() == Some(c));
    if module == Module::Mail && composing {
        compose_screen(app, ui);
        return;
    }
    // A message that went away (deleted, moved) goes back to the list.
    if module == Module::Mail && app.phone.screen == Screen::Message && app.session.sel.focus().is_none() {
        app.phone.screen = Screen::List;
    }
    if module == Module::Mail && app.phone.screen == Screen::Message {
        action_bar(app, ui);
    } else {
        tab_bar(app, ui);
    }
    if module != Module::Mail {
        let title = match module {
            Module::Calendar => tl!("Calendar"),
            Module::People => tl!("People"),
            _ => tl!("Tasks"),
        };
        let picked = match module {
            Module::People => app.session.sel.contact.is_some(),
            Module::Tasks => app.session.sel.task.is_some(),
            _ => false,
        };
        if !picked {
            app.phone.detail = false;
        }
        top_bar(ui, "phone_bar", |ui| {
            if app.phone.detail {
                if button(ui, "back", tl!("Back")) {
                    app.phone.detail = false;
                }
            } else {
                ui.add_space(12.0);
            }
            ui.label(RichText::new(title).font(semibold(17.0)).color(t.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(4.0);
                account_button(app, ui);
                if module == Module::Tasks && !app.phone.detail {
                    task_filters(app, ui);
                }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| match module {
            Module::Calendar => crate::calendar_view::show(app, ui),
            Module::People => crate::people_view::show(app, ui),
            _ => crate::tasks_view::show(app, ui),
        });
        // A tap on a contact or a task shows it.
        if let Some(pos) = tapped(ui) {
            let kind = if module == Module::People { "contact" } else { "task" };
            if module != Module::Calendar && app.hit.at(kind, pos).is_some() {
                app.phone.detail = true;
            }
        }
        return;
    }
    match app.phone.screen {
        Screen::Folders => folders_screen(app, ui),
        Screen::List => list_screen(app, ui),
        Screen::Message => message_screen(app, ui),
    }
}

/// A bar across the top, `BAR_H` high, laid out left to right.
fn top_bar(ui: &mut Ui, id: &'static str, add: impl FnOnce(&mut Ui)) {
    let t = Tokens::get(ui.ctx());
    egui::Panel::top(id)
        .exact_size(BAR_H)
        .resizable(false)
        .frame(egui::Frame::NONE.fill(t.title_bar).stroke(egui::Stroke::new(1.0, t.border)))
        .show(ui, |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                add(ui);
            });
        });
}

/// A finger-sized icon button.
fn button(ui: &mut Ui, icon: &str, tip: &str) -> bool {
    let t = Tokens::get(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::click());
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(r.shrink(2.0), 8.0, t.pressed);
    }
    crate::icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(ICON, ICON)), icon, t.icon, t.accent);
    resp.on_hover_text(tip).clicked()
}

/// A title that takes what room is left on the bar, cut short when it doesn't fit.
fn title(ui: &mut Ui, text: &str, room: f32) {
    let t = Tokens::get(ui.ctx());
    let w = (ui.available_width() - room).max(40.0);
    ui.add_sized(vec2(w, BAR_H), egui::Label::new(RichText::new(text).font(semibold(17.0)).color(t.text)).truncate().halign(Align::LEFT));
}

/// The account's picture, which opens the account panel (or File › Info).
fn account_button(app: &mut MailApp, ui: &mut Ui) {
    let me = app.session.mailbox.folder(app.session.view.folder).and_then(|f| app.session.mailbox.account(f.account)).or(app.session.mailbox.default_account());
    let address = me.map(|a| a.address()).unwrap_or_default();
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
    crate::widgets::avatar(ui, r.center(), 15.0, &address);
    if resp.clicked() {
        if crate::account_panel::offered() {
            crate::account_panel::toggle();
        } else {
            let _ = app.run("ui.backstage", json!({"value": true, "page": "info"}));
        }
    }
    crate::account_panel::poll(app, ui.ctx());
    crate::account_panel::show(app, ui.ctx(), r);
}

/// Mail, Calendar, People and Tasks across the foot of the screen.
fn tab_bar(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let tabs = [
        (Module::Mail, "mail", tl!("Mail"), "view.mail"),
        (Module::Calendar, "calendar", tl!("Calendar"), "view.calendar"),
        (Module::People, "people", tl!("People"), "view.people"),
        (Module::Tasks, "tasks", tl!("Tasks"), "view.tasks"),
    ];
    egui::Panel::bottom("phone_tabs")
        .exact_size(TAB_H)
        .resizable(false)
        .frame(egui::Frame::NONE.fill(t.nav).stroke(egui::Stroke::new(1.0, t.border)))
        .show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let w = full.width() / tabs.len() as f32;
            for (i, (module, icon, label, command)) in tabs.into_iter().enumerate() {
                let r = Rect::from_min_size(egui::pos2(full.min.x + w * i as f32, full.min.y), vec2(w, full.height()));
                let on = app.session.view.module == module;
                let resp = cell(ui, r, ("phone_tab", i), icon, label, on);
                app.hit.add("module", i as u64, r);
                if resp.clicked() {
                    if on && module == Module::Mail {
                        // Mail again: back to its list.
                        app.phone.screen = Screen::List;
                    } else {
                        let _ = app.run(command, json!({}));
                        app.phone.detail = false;
                        // A week's seven columns don't fit a phone: its calendar shows a day.
                        if module == Module::Calendar && matches!(app.session.view.calendar, mailcraft_engine::CalView::Week | mailcraft_engine::CalView::WorkWeek) {
                            let _ = app.run("view.day", json!({}));
                        }
                    }
                }
            }
        });
}

/// Where the pointer was let go this frame after a tap (pressed and let go without moving).
fn tapped(ui: &Ui) -> Option<egui::Pos2> {
    ui.ctx().input(|i| if i.pointer.any_click() { i.pointer.interact_pos() } else { None })
}

fn list_screen(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let folder = app.session.mailbox.folder(app.session.view.folder).map(|f| crate::nav::result_folder_label(&app.session.mailbox, f)).unwrap_or_default();
    top_bar(ui, "phone_bar", |ui| {
        if button(ui, "folderPane", tl!("Folders")) {
            app.phone.screen = Screen::Folders;
        }
        title(ui, &folder, 4.0 * 44.0 + 8.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(4.0);
            if button(ui, "new", tl!("New Email")) {
                let _ = app.run("mail.new", json!({}));
            }
            account_button(app, ui);
            let tip = if app.syncing() { tl!("Sending and receiving…") } else { tl!("Send/Receive All Folders") };
            if button(ui, "sendReceive", tip) {
                let _ = app.run("ui.sync", json!({}));
            }
            if button(ui, "search", tl!("Search")) {
                app.phone.searching = !app.phone.searching;
                if app.phone.searching {
                    app.search_focus = true;
                } else if !app.session.view.search.is_empty() {
                    app.search_text.clear();
                    let _ = app.execute("view.clearSearch", json!({}));
                }
            }
        });
    });
    if app.phone.searching || !app.session.view.search.is_empty() {
        search_bar(app, ui);
    }
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.surface)).show(ui, |ui| crate::mail_view::list(app, ui));
    // A tap on a message opens it.
    if let Some(pos) = tapped(ui)
        && app.hit.at("message", pos).is_some()
        && app.session.sel.messages.len() == 1
    {
        app.phone.screen = Screen::Message;
    }
}

/// The search box under the bar, while a search is open.
fn search_bar(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    egui::Panel::top("phone_search")
        .exact_size(44.0)
        .resizable(false)
        .frame(egui::Frame::NONE.fill(t.title_bar).inner_margin(egui::Margin::symmetric(8, 6)))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let id = ui.scope_id().with("phone_search_box");
                let focused = ui.memory(|m| m.has_focus(id));
                if !focused && app.search_text != app.session.view.search {
                    app.search_text = app.session.view.search.clone();
                }
                let w = ui.available_width() - 48.0;
                let resp = ui.add_sized(
                    vec2(w, 32.0),
                    egui::TextEdit::singleline(&mut app.search_text).id(id).hint_text(tl!("Search")).font(regular(15.0)).margin(vec2(8.0, 6.0)),
                );
                if std::mem::take(&mut app.search_focus) {
                    resp.request_focus();
                }
                if resp.changed() {
                    let text = app.search_text.clone();
                    let _ = app.execute("view.search", json!({"query": text}));
                }
                if button(ui, "close", tl!("Close Search")) {
                    app.phone.searching = false;
                    app.search_text.clear();
                    let _ = app.execute("view.clearSearch", json!({}));
                }
            });
        });
}

fn folders_screen(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let before = *app.phone.folder.get_or_insert(app.session.view.folder);
    top_bar(ui, "phone_bar", |ui| {
        if button(ui, "back", tl!("Back")) {
            app.phone.screen = Screen::List;
        }
        title(ui, tl!("Folders"), 52.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            account_button(app, ui);
        });
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel)).show(ui, |ui| crate::nav::folder_tree(app, ui));
    // Another folder chosen, or the one in view tapped again: its messages.
    let now = app.session.view.folder;
    let again = tapped(ui).and_then(|pos| app.hit.at("folder", pos)).is_some_and(|id| id == now);
    if now != before || again {
        app.phone.screen = Screen::List;
    }
    app.phone.folder = if app.phone.screen == Screen::Folders { Some(now) } else { None };
}

fn message_screen(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let folder = app.session.mailbox.folder(app.session.view.folder).map(|f| crate::nav::result_folder_label(&app.session.mailbox, f)).unwrap_or_default();
    top_bar(ui, "phone_bar", |ui| {
        // Back names where it goes, as the platforms' own mail apps do.
        let (r, resp) = ui.allocate_exact_size(vec2(44.0 + 8.0 + text_width(ui, &folder).min(140.0), 44.0), Sense::click());
        if resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(r.shrink(2.0), 8.0, t.pressed);
        }
        crate::icons::paint(ui.painter(), Rect::from_center_size(egui::pos2(r.min.x + 22.0, r.center().y), vec2(ICON, ICON)), "back", t.accent_text, t.accent);
        let galley = ui.painter().layout(folder.clone(), regular(16.0), t.accent_text, 140.0);
        let galley = if galley.rows.len() > 1 { ui.painter().layout_no_wrap(String::new(), regular(16.0), t.accent_text) } else { galley };
        ui.painter().galley(egui::pos2(r.min.x + 40.0, r.center().y - galley.size().y / 2.0), galley, t.accent_text);
        if resp.on_hover_text(tl!("Back")).clicked() {
            app.phone.screen = Screen::List;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(4.0);
            if button(ui, "moveDown", tl!("Next Message")) {
                let _ = app.run("mail.next", json!({}));
            }
            if button(ui, "moveUp", tl!("Previous Message")) {
                let _ = app.run("mail.previous", json!({}));
            }
        });
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.surface)).show(ui, |ui| crate::reading::show(app, ui));
}

fn text_width(ui: &Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), regular(16.0), egui::Color32::WHITE).size().x
}

/// The actions on the message being read, at the foot of the screen where a thumb reaches them,
/// in place of the modules.
fn action_bar(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let actions = [
        ("reply", tl!("Reply"), "mail.reply"),
        ("replyAll", tl!("Reply All"), "mail.replyAll"),
        ("forward", tl!("Forward"), "mail.forward"),
        ("delete", tl!("Delete"), "mail.delete"),
    ];
    egui::Panel::bottom("phone_actions")
        .exact_size(TAB_H)
        .resizable(false)
        .frame(egui::Frame::NONE.fill(t.nav).stroke(egui::Stroke::new(1.0, t.border)))
        .show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let w = full.width() / (actions.len() + 1) as f32;
            for (i, (icon, label, command)) in actions.into_iter().enumerate() {
                let r = Rect::from_min_size(egui::pos2(full.min.x + w * i as f32, full.min.y), vec2(w, full.height()));
                if cell(ui, r, ("phone_action", i), icon, label, false).clicked() {
                    let _ = app.run(command, json!({}));
                }
            }
            let r = Rect::from_min_size(egui::pos2(full.min.x + w * actions.len() as f32, full.min.y), vec2(w, full.height()));
            let resp = cell(ui, r, ("phone_action", 9), "more", tl!("More"), false);
            more_menu(app, &resp);
        });
}

/// One button of a bar at the foot: an icon over its name.
fn cell(ui: &mut Ui, r: Rect, id: impl std::hash::Hash + std::fmt::Debug, icon: &str, label: &str, on: bool) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 4.0)), 10.0, t.pressed);
    }
    let c = if on { t.accent } else { t.icon };
    crate::icons::paint(ui.painter(), Rect::from_center_size(egui::pos2(r.center().x, r.min.y + 20.0), vec2(ICON, ICON)), icon, c, t.accent);
    ui.painter().text(
        egui::pos2(r.center().x, r.min.y + 42.0),
        egui::Align2::CENTER_CENTER,
        label,
        if on { semibold(11.0) } else { regular(11.0) },
        if on { t.accent_text } else { t.text_dim },
    );
    resp
}

/// The task filters (Active, Today, …), which the desktop shows in a pane of their own.
fn task_filters(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::click());
    crate::icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(ICON, ICON)), "filter", t.icon, t.accent);
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(180.0);
        ui.style_mut().spacing.button_padding = vec2(10.0, 8.0);
        for filter in mailcraft_engine::TaskFilter::ALL {
            if ui.selectable_label(app.session.view.task_filter == filter, tl!(filter.label())).clicked() {
                let _ = app.run("view.taskFilter", json!({"value": filter}));
                ui.close();
            }
        }
    });
}

/// More, at the foot of a message: what the ribbon has that the bar has no room for.
fn more_menu(app: &mut MailApp, resp: &egui::Response) {
    egui::Popup::menu(resp).show(|ui| {
        ui.set_min_width(220.0);
        ui.style_mut().spacing.button_padding = vec2(12.0, 11.0);
        // The menu opens upward from the finger: Move, whose folders open beside it, is at the top,
        // away from where the finger rests.
        ui.menu_button(tl!("Move to Folder"), |ui| crate::ribbon::menu_contents(ui, app, crate::ribbon::Menu::MoveMessages));
        ui.separator();
        let read = app.session.sel.focus().and_then(|id| app.session.mailbox.messages.get(&id)).is_some_and(|m| m.read);
        let items: [(&str, &str); 3] = [
            (if read { tl!("Mark as Unread") } else { tl!("Mark as Read") }, "mail.toggleRead"),
            (tl!("Flag / Unflag"), "mail.flag"),
            (tl!("Junk"), "mail.junk"),
        ];
        for (label, command) in items {
            if ui.add(egui::Button::new(label).min_size(vec2(ui.available_width(), 0.0))).clicked() {
                let _ = app.run(command, json!({}));
                ui.close();
            }
        }
    });
}

fn compose_screen(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    // (The message's own toolbar has Send and Close: no second bar over it.)
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.surface)).show(ui, |ui| {
        let compose = app.session.compose_id();
        ui.push_id(("compose", compose), |ui| crate::compose::show(app, ui));
    });
}
