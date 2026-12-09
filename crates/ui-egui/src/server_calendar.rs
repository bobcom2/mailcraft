// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! (Hestia build.) The calendars kept on this computer, mirrored to a calendar the account's own
//! server keeps (CalDAV, through the page that serves MailCraft), so that every browser the owner
//! signs in on has the same calendar: what is made, accepted, changed or deleted here goes up a
//! moment later, and what another browser did comes down every half minute.
//!
//! The calendars stay MailCraft's own ([`mailcraft_model::Origin::is_local`]): meetings are still
//! answered, sent and called off by mail as for any calendar kept here; only a copy of each event
//! lives on the server. Each event is one `.ics` there, named by the SHA-256 of its key (its
//! `UID`, and for one of several events that share a `UID`, the day too). Next to what other
//! programs read, it carries MailCraft's own record of the event (`X-MAILCRAFT-JSON`), which is
//! taken in place of the iCalendar text as long as that still says what was written (another
//! program may have changed it, and a browser in another time zone reads the times otherwise).
//!
//! How a run decides, by the server's list (name and ETag of each event) and what this session
//! saw of each:
//!
//! - here and there, the server's unchanged since this session last saw it: changed here, it goes
//!   up (only if the server still has that version);
//! - here and there, changed there (or not seen yet this session): the server's copy comes down
//!   and is taken (a change made in both places at once: the server's wins);
//! - there and no longer here, and the server's is what this session saw: it was deleted here,
//!   and is deleted there (only if the server still has that version);
//! - there and never here: it comes down;
//! - here and not there: when it was there before (this session saw it, or this browser did in
//!   an earlier one), it was deleted there and goes here too; else it is new and goes up.
//!
//! A calendar app on a phone reaches the same calendar (CalDAV, through the server): what it
//! makes has a name of its own, which the server changes to MailCraft's before the list comes;
//! what it changes comes down like a change made in another browser, in the calendar it was in.
//!
//! The page offers `window.mailcraftCalendar(request)`, JSON text in and a promise of JSON text
//! out: `{"op": "load"}` answers `{"known": {name: etag}}` (what this browser last had of the
//! server's list, for the account), `{"op": "save", "known": …}` keeps it, and `{"op": "sync",
//! "body": …}` asks the server (`/jmap/calendar`: `get`, `put`, `delete`; answers `items`, `got`,
//! `put`, `deleted`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};

use base64::Engine as _;
use mailcraft_model::{Event, Id, Rights};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{MailApp, now_ms};

/// How often the server is asked when nothing changed here, and how soon after a change.
const EVERY_MS: f64 = 30_000.0;
const AFTER_CHANGE_MS: f64 = 1_500.0;
/// The longest wait after trouble.
const LONGEST_MS: f64 = 600_000.0;
/// Most events read and written in one run; the rest go with the next, soon after.
const MOST_AT_ONCE: usize = 200;
/// The longest line of the iCalendar text, before it is folded.
const FOLD: usize = 74;

/// What the page answers: the JSON text, or why not.
pub type CalendarAnswer = Result<String, String>;

enum Phase {
    Idle,
    Loading(Receiver<CalendarAnswer>),
    Listing(Receiver<CalendarAnswer>),
    Writing(Receiver<CalendarAnswer>, Box<Plan>),
}

/// What a run decided after the server's list, for when the server has answered.
#[derive(Default)]
struct Plan {
    /// Each event that went up: its hash as it went.
    puts: HashMap<String, u64>,
    /// Those asked for: the hash the event here had then (`None`: not here).
    gets: HashMap<String, Option<u64>>,
    deletes: HashSet<String>,
}

/// What the mirror keeps between frames.
pub(crate) struct Mirror {
    phase: Phase,
    /// The mailbox it is for ([`mailcraft_engine::Session::openings`]).
    opening: u64,
    loaded: bool,
    /// The server's list as this browser last had it (kept by the page): name, ETag.
    known: BTreeMap<String, String>,
    /// What this session saw of each event on the server: its ETag, and the event's hash here then.
    seen: HashMap<String, (String, u64)>,
    /// Events the server has that can't be read here: left alone for the session.
    unreadable: HashSet<String>,
    next_at: f64,
    wait: f64,
    /// The mailbox's revision, and the hash of what is mirrored, when last looked at.
    rev: u64,
    sum: u64,
    looked_at: f64,
    /// Trouble was said once.
    told: bool,
}

impl Default for Mirror {
    fn default() -> Self {
        Mirror {
            phase: Phase::Idle,
            opening: 0,
            loaded: false,
            known: BTreeMap::new(),
            seen: HashMap::new(),
            unreadable: HashSet::new(),
            next_at: 0.0,
            wait: EVERY_MS,
            rev: u64::MAX,
            sum: 0,
            looked_at: 0.0,
            told: false,
        }
    }
}

/// An event mirrored, as the run sees it.
struct Local {
    id: Id,
    hash: u64,
}

/// FNV-1a, 64 bits: the same in every build and on every machine.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes())
}

fn unb64(text: &str) -> Option<String> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text.trim().as_bytes()).ok().and_then(|b| String::from_utf8(b).ok())
}

/// The name of an event's file on the server: SHA-256 of its key, hex.
fn name_of(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// An event as it is compared and carried: without what only this mailbox calls it.
fn portable(e: &Event) -> Event {
    Event { id: 0, calendar: 0, ..e.clone() }
}

/// What says whether the iCalendar text still says what was written: its times, place, words and
/// how it repeats, as this browser reads them.
fn fingerprint(e: &Event) -> u64 {
    let text = format!(
        "{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}|{:?}",
        e.title, e.location, e.start, e.end, e.all_day, e.recurrence, e.exceptions, e.description
    );
    fnv(text.as_bytes())
}

/// One property line, folded as iCalendar wants (the value is ASCII).
fn folded(name: &str, value: &str) -> String {
    let line = format!("{name}:{value}");
    let mut out = String::new();
    let mut rest = line.as_str();
    let mut first = true;
    while !rest.is_empty() {
        let take = if first { FOLD } else { FOLD - 1 };
        let at = rest.char_indices().nth(take).map_or(rest.len(), |(at, _)| at);
        if !first {
            out.push(' ');
        }
        out.push_str(&rest[..at]);
        out.push_str("\r\n");
        rest = &rest[at..];
        first = false;
    }
    out
}

/// The properties of the first `VEVENT` of an iCalendar text, unfolded: name (upper case, without
/// parameters) and value.
fn properties(ics: &str) -> Vec<(String, String)> {
    let unfolded = ics.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "").replace("\n\t", "");
    let mut out = Vec::new();
    let mut inside = false;
    for line in unfolded.lines() {
        let line = line.trim_end_matches('\r');
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            inside = true;
            continue;
        }
        if line.eq_ignore_ascii_case("END:VEVENT") {
            break;
        }
        if inside && let Some((name, value)) = line.split_once(':') {
            let name = name.split(';').next().unwrap_or_default().to_ascii_uppercase();
            out.push((name, value.to_string()));
        }
    }
    out
}

impl MailApp {
    /// The calendars that are mirrored: kept on this computer, the owner's to change, no copy of a
    /// file on the web.
    fn mirrored_calendars(&self) -> Vec<(Id, String)> {
        self.session
            .mailbox
            .calendars
            .iter()
            .filter(|c| c.origin.is_local() && c.subscription.is_none() && c.rights == Rights::Edit)
            .map(|c| (c.id, c.name.clone()))
            .collect()
    }

    /// Give every mirrored event without a `UID` one: it is what names it on the server.
    fn mirror_give_uids(&mut self) {
        let calendars: HashSet<Id> = self.mirrored_calendars().into_iter().map(|(id, _)| id).collect();
        let without: Vec<Id> = self
            .session
            .mailbox
            .events
            .values()
            .filter(|e| calendars.contains(&e.calendar) && e.origin.is_local() && e.uid.trim().is_empty())
            .map(|e| e.id)
            .collect();
        if without.is_empty() {
            return;
        }
        let stamp = now_ms() as u64;
        for id in without {
            if let Ok(e) = self.session.mailbox.event_mut(id) {
                e.uid = format!("mc-{stamp:x}-{id:x}@mailcraft");
            }
        }
        self.session.mailbox_changed();
    }

    /// The events that are mirrored, by name, with each one's key.
    fn mirror_local(&self) -> BTreeMap<String, (Local, String)> {
        let calendars: HashMap<Id, String> = self.mirrored_calendars().into_iter().collect();
        let events: Vec<&Event> = self
            .session
            .mailbox
            .events
            .values()
            .map(AsRef::as_ref)
            .filter(|e| calendars.contains_key(&e.calendar) && e.origin.is_local() && !e.uid.trim().is_empty())
            .collect();
        let mut by_uid: HashMap<&str, usize> = HashMap::new();
        for e in &events {
            *by_uid.entry(e.uid.trim()).or_default() += 1;
        }
        let mut out = BTreeMap::new();
        for e in events {
            let uid = e.uid.trim();
            // A series is its UID; one of several events that share a UID (an occurrence made an
            // event of its own) is its UID and its day; the same day twice, its id here too.
            let mut key = if by_uid.get(uid).copied().unwrap_or(0) <= 1 || e.recurrence.is_some() {
                uid.to_string()
            } else {
                format!("{uid}#{}", e.start.date.iso())
            };
            if out.contains_key(&name_of(&key)) {
                key = format!("{key}#{}", e.id);
            }
            let calendar = calendars.get(&e.calendar).cloned().unwrap_or_default();
            out.insert(name_of(&key), (Local { id: e.id, hash: self.mirror_hash(e, &calendar) }, key));
        }
        out
    }

    fn mirror_hash(&self, e: &Event, calendar: &str) -> u64 {
        let text = serde_json::to_string(&portable(e)).unwrap_or_default();
        fnv(format!("{calendar}\u{1}{text}").as_bytes())
    }

    /// The iCalendar text an event goes up as.
    fn mirror_ics(&self, e: &Event, key: &str, calendar: &str) -> String {
        let opts = mailcraft_ical::WriteOptions { method: String::new(), now: mailcraft_time::now() };
        let ics = mailcraft_ical::write_in(&[e], &[], &opts, Some(self.session.zone()));
        // What the text says, as it is read back here: what tells whether it still says that.
        let offset = |ts| self.session.offset_at(ts);
        let read = mailcraft_ical::parse(&ics, &offset);
        let sum = read.events.first().map(fingerprint).unwrap_or_default();
        let json = serde_json::to_string(&portable(e)).unwrap_or_default();
        let mut extra = String::new();
        extra.push_str(&folded("X-MAILCRAFT-KEY", &b64(key)));
        extra.push_str(&folded("X-MAILCRAFT-CALENDAR", &b64(calendar)));
        extra.push_str(&folded("X-MAILCRAFT-SUM", &format!("{sum:016x}")));
        extra.push_str(&folded("X-MAILCRAFT-JSON", &b64(&json)));
        match ics.find("END:VEVENT") {
            Some(at) => format!("{}{extra}{}", &ics[..at], &ics[at..]),
            None => ics,
        }
    }

    /// An event as the server has it: the event, and the calendar it goes in (by name).
    fn mirror_read(&self, ics: &str) -> Option<(Event, String)> {
        let props = properties(ics);
        let prop = |name: &str| props.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        let calendar = prop("X-MAILCRAFT-CALENDAR").and_then(unb64).unwrap_or_default();
        let offset = |ts| self.session.offset_at(ts);
        let read = mailcraft_ical::parse(ics, &offset).events.into_iter().next();
        let ours = prop("X-MAILCRAFT-JSON").and_then(unb64).and_then(|json| serde_json::from_str::<Event>(&json).ok());
        let sum = prop("X-MAILCRAFT-SUM").and_then(|s| u64::from_str_radix(s.trim(), 16).ok());
        let event = match (ours, &read) {
            // Still what was written: MailCraft's record, which says everything.
            (Some(ours), Some(read)) if sum == Some(fingerprint(read)) => ours,
            (_, Some(read)) => read.clone(),
            (Some(ours), None) => ours,
            (None, None) => return None,
        };
        Some((portable(&event), calendar))
    }

    /// Keep the mirror going: called every frame.
    pub(crate) fn server_calendar_tick(&mut self, ctx: &egui::Context) {
        if self.services.server_calendar.is_none() {
            return;
        }
        let opening = self.session.openings();
        if self.mirror.opening != opening {
            self.mirror = Mirror { opening, ..Mirror::default() };
        }
        let now = now_ms();
        match std::mem::replace(&mut self.mirror.phase, Phase::Idle) {
            Phase::Idle => {}
            Phase::Loading(rx) => match rx.try_recv() {
                Ok(answer) => self.mirror_loaded(answer, now),
                Err(TryRecvError::Empty) => self.mirror.phase = Phase::Loading(rx),
                Err(TryRecvError::Disconnected) => self.mirror_trouble("the page gave no answer".into(), now),
            },
            Phase::Listing(rx) => match rx.try_recv() {
                Ok(Ok(text)) => self.mirror_listed(&text, now),
                Ok(Err(why)) => self.mirror_trouble(why, now),
                Err(TryRecvError::Empty) => self.mirror.phase = Phase::Listing(rx),
                Err(TryRecvError::Disconnected) => self.mirror_trouble("the page gave no answer".into(), now),
            },
            Phase::Writing(rx, plan) => match rx.try_recv() {
                Ok(Ok(text)) => self.mirror_written(&text, *plan, now),
                Ok(Err(why)) => self.mirror_trouble(why, now),
                Err(TryRecvError::Empty) => self.mirror.phase = Phase::Writing(rx, plan),
                Err(TryRecvError::Disconnected) => self.mirror_trouble("the page gave no answer".into(), now),
            },
        }
        if !matches!(self.mirror.phase, Phase::Idle) {
            return;
        }
        if !self.mirror.loaded {
            if let Some(rx) = self.mirror_ask(json!({"op": "load"})) {
                self.mirror.phase = Phase::Loading(rx);
            }
            return;
        }
        // Something changed in the mailbox: whether it is in what is mirrored (looked at a few
        // times a second at most).
        if self.session.rev() != self.mirror.rev && now - self.mirror.looked_at > 500.0 {
            self.mirror.rev = self.session.rev();
            self.mirror.looked_at = now;
            let sum = self.mirror_sum();
            if sum != self.mirror.sum {
                self.mirror.sum = sum;
                self.mirror.next_at = self.mirror.next_at.min(now + AFTER_CHANGE_MS);
            }
        }
        if now >= self.mirror.next_at && !self.offline() {
            self.mirror_give_uids();
            if let Some(rx) = self.mirror_ask(json!({"op": "sync", "body": {}})) {
                self.mirror.phase = Phase::Listing(rx);
            }
            return;
        }
        let left = (self.mirror.next_at - now).clamp(250.0, EVERY_MS);
        ctx.request_repaint_after(std::time::Duration::from_millis(left as u64));
    }

    /// The hash of everything mirrored: what says that something in it changed.
    fn mirror_sum(&self) -> u64 {
        let local = self.mirror_local();
        let mut text = String::new();
        for (name, (l, _)) in &local {
            text.push_str(&format!("{name}:{:x};", l.hash));
        }
        fnv(text.as_bytes())
    }

    fn mirror_ask(&self, request: Value) -> Option<Receiver<CalendarAnswer>> {
        let hook = self.services.server_calendar.as_ref()?;
        Some(hook(request.to_string()))
    }

    fn mirror_loaded(&mut self, answer: CalendarAnswer, now: f64) {
        let known = answer.ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let known = known.as_ref().and_then(|v| v.get("known")).and_then(Value::as_object);
        self.mirror.known = known
            .into_iter()
            .flatten()
            .filter_map(|(name, etag)| Some((name.clone(), etag.as_str()?.to_string())))
            .filter(|(name, _)| name.len() == 64)
            .collect();
        self.mirror.loaded = true;
        self.mirror.next_at = now;
    }

    fn mirror_trouble(&mut self, why: String, now: f64) {
        log::warn!("server calendar: {why}");
        self.mirror.wait = (self.mirror.wait * 2.0).clamp(EVERY_MS, LONGEST_MS);
        self.mirror.next_at = now + self.mirror.wait;
        if !self.mirror.loaded {
            // (Without what this browser knew, nothing here is taken for deleted there.)
            self.mirror.loaded = true;
        }
        if !self.mirror.told {
            self.mirror.told = true;
            self.status(format!("The calendar couldn't be kept in step with the server: {why}"));
        }
    }

    /// The server's list came: decide, take out here what was deleted there, and ask for the rest.
    fn mirror_listed(&mut self, text: &str, now: f64) {
        let Some(items) = serde_json::from_str::<Value>(text).ok().and_then(|v| v.get("items").cloned()).and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        }) else {
            self.mirror_trouble("the server's answer couldn't be read".into(), now);
            return;
        };
        let items: BTreeMap<String, String> =
            items.into_iter().filter_map(|(name, etag)| Some((name, etag.as_str()?.to_string()))).filter(|(n, _)| n.len() == 64).collect();
        let local = self.mirror_local();
        let calendars: HashMap<Id, String> = self.mirrored_calendars().into_iter().collect();
        let mut plan = Plan::default();
        let (mut gets, mut puts, mut deletes) = (Vec::new(), Vec::new(), Vec::new());
        let mut gone_here: Vec<(String, Id)> = Vec::new();
        let busy = |gets: &Vec<String>, puts: &Vec<Value>| gets.len() + puts.len() >= MOST_AT_ONCE;
        let mut more = false;
        for (name, etag) in &items {
            if self.mirror.unreadable.contains(name) {
                continue;
            }
            let here = local.get(name);
            let seen = self.mirror.seen.get(name);
            match (here, seen) {
                (Some((l, _)), Some((seen_etag, seen_hash))) if seen_etag == etag => {
                    if l.hash != *seen_hash {
                        if busy(&gets, &puts) {
                            more = true;
                            continue;
                        }
                        if let Some(put) = self.mirror_put(l, name, Some(etag), &local, &calendars) {
                            plan.puts.insert(name.clone(), l.hash);
                            puts.push(put);
                        }
                    }
                }
                (Some((l, _)), _) => {
                    if busy(&gets, &puts) {
                        more = true;
                        continue;
                    }
                    plan.gets.insert(name.clone(), Some(l.hash));
                    gets.push(name.clone());
                }
                (None, Some((seen_etag, _))) if seen_etag == etag => {
                    plan.deletes.insert(name.clone());
                    deletes.push(json!({"name": name, "etag": etag}));
                }
                (None, _) => {
                    if busy(&gets, &puts) {
                        more = true;
                        continue;
                    }
                    plan.gets.insert(name.clone(), None);
                    gets.push(name.clone());
                }
            }
        }
        for (name, (l, _)) in &local {
            if items.contains_key(name) {
                continue;
            }
            if self.mirror.known.contains_key(name) || self.mirror.seen.contains_key(name) {
                // It was there, and is no more: deleted in another browser.
                gone_here.push((name.clone(), l.id));
                continue;
            }
            if busy(&gets, &puts) {
                more = true;
                continue;
            }
            if let Some(put) = self.mirror_put(l, name, None, &local, &calendars) {
                plan.puts.insert(name.clone(), l.hash);
                puts.push(put);
            }
        }
        if !gone_here.is_empty() {
            for (name, id) in &gone_here {
                let _ = self.session.mailbox.remove_event(*id);
                if self.session.sel.event == Some(*id) {
                    (self.session.sel.event, self.session.sel.event_day) = (None, None);
                }
                self.mirror.seen.remove(name);
                self.mirror.known.remove(name);
            }
            self.session.mailbox_changed();
        }
        // What is known of the list from now on: the server's.
        self.mirror.known = items.clone();
        if gets.is_empty() && puts.is_empty() && deletes.is_empty() {
            self.mirror_done(more, now);
            return;
        }
        match self.mirror_ask(json!({"op": "sync", "body": {"get": gets, "put": puts, "delete": deletes}})) {
            Some(rx) => self.mirror.phase = Phase::Writing(rx, Box::new(plan)),
            None => self.mirror_done(more, now),
        }
        if more {
            self.mirror.next_at = now;
        }
    }

    fn mirror_put(
        &self,
        l: &Local,
        name: &str,
        etag: Option<&String>,
        local: &BTreeMap<String, (Local, String)>,
        calendars: &HashMap<Id, String>,
    ) -> Option<Value> {
        let e = self.session.mailbox.event(l.id)?;
        let key = local.get(name).map(|(_, key)| key.as_str())?;
        let calendar = calendars.get(&e.calendar).cloned().unwrap_or_default();
        let ics = self.mirror_ics(e, key, &calendar);
        Some(json!({"name": name, "ics": ics, "etag": etag}))
    }

    /// The server answered the writes and the reads.
    fn mirror_written(&mut self, text: &str, plan: Plan, now: f64) {
        let Some(answer) = serde_json::from_str::<Value>(text).ok() else {
            self.mirror_trouble("the server's answer couldn't be read".into(), now);
            return;
        };
        let items: BTreeMap<String, String> = answer
            .get("items")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(name, etag)| Some((name.clone(), etag.as_str()?.to_string())))
            .collect();
        let mut changed = false;
        for (name, hash) in &plan.puts {
            let put = answer.get("put").and_then(|p| p.get(name));
            let status = put.and_then(|p| p.get("status")).and_then(Value::as_u64).unwrap_or(0);
            let etag = put.and_then(|p| p.get("etag")).and_then(Value::as_str).unwrap_or_default();
            if status == 200 && !etag.is_empty() {
                self.mirror.seen.insert(name.clone(), (etag.to_string(), *hash));
            } else {
                // Changed there meanwhile (412) or refused: the server's copy is read next time.
                self.mirror.seen.remove(name);
                if status != 412 {
                    log::warn!("server calendar: an event couldn't go up ({status})");
                }
            }
        }
        for name in &plan.deletes {
            let status = answer.get("deleted").and_then(|d| d.get(name)).and_then(Value::as_u64).unwrap_or(0);
            self.mirror.seen.remove(name);
            if status == 200 || status == 404 {
                self.mirror.known.remove(name);
            }
        }
        // What came down: taken in, unless it was changed here meanwhile (it goes up next time).
        let got = answer.get("got").and_then(Value::as_object).cloned().unwrap_or_default();
        let calendars = self.mirrored_calendars();
        let local = self.mirror_local();
        for (name, was) in &plan.gets {
            let Some(ics) = got.get(name).and_then(Value::as_str) else { continue };
            let Some(etag) = items.get(name).cloned() else { continue };
            let Some((event, calendar)) = self.mirror_read(ics) else {
                self.mirror.unreadable.insert(name.clone());
                continue;
            };
            let here = local.get(name).map(|(l, _)| (l.id, l.hash));
            if here.map(|(_, hash)| hash) != *was {
                continue;
            }
            // (A calendar app that changed it may have left out which calendar: it stays where it is.)
            let named = calendars.iter().find(|(_, n)| !calendar.is_empty() && *n == calendar);
            let into = match (named, here) {
                (Some((id, _)), _) => *id,
                (None, Some(_)) => 0,
                (None, None) => calendars.first().map_or(0, |(id, _)| *id),
            };
            let stored = match here {
                Some((id, _)) => {
                    let Ok(e) = self.session.mailbox.event_mut(id) else { continue };
                    let calendar_id = if into == 0 { e.calendar } else { into };
                    *e = Event { id, calendar: calendar_id, ..event };
                    id
                }
                None => match self.session.mailbox.add_event(Event { id: 0, calendar: into, ..event }) {
                    Ok(id) => id,
                    Err(_) => continue,
                },
            };
            changed = true;
            let Some(e) = self.session.mailbox.event(stored) else { continue };
            let calendar_name = self.session.mailbox.calendar(e.calendar).map(|c| c.name.clone()).unwrap_or_default();
            let hash = self.mirror_hash(e, &calendar_name);
            self.mirror.seen.insert(name.clone(), (etag, hash));
        }
        if changed {
            self.session.mailbox_changed();
        }
        self.mirror.known = items;
        self.mirror_done(false, now);
    }

    /// A run ended well: keep what is known of the server's list, and ask again in a while.
    fn mirror_done(&mut self, more: bool, now: f64) {
        self.mirror.wait = EVERY_MS;
        self.mirror.told = false;
        self.mirror.next_at = if more { now } else { now + EVERY_MS };
        self.mirror.sum = self.mirror_sum();
        let known: serde_json::Map<String, Value> = self.mirror.known.iter().map(|(n, e)| (n.clone(), Value::String(e.clone()))).collect();
        // (What the page answers to a save is of no interest.)
        let _ = self.mirror_ask(json!({"op": "save", "known": known}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use mailcraft_engine::Session;
    use mailcraft_model::Mailbox;
    use mailcraft_time::DateTime;

    use crate::Services;

    /// The server's calendar, as /jmap/calendar answers: name -> (etag, ics).
    #[derive(Default)]
    struct Server {
        items: BTreeMap<String, (String, String)>,
        made: u64,
    }

    impl Server {
        fn answer(&mut self, request: &str) -> String {
            let ask: Value = serde_json::from_str(request).unwrap();
            match ask["op"].as_str().unwrap() {
                "load" => return json!({"known": {}}).to_string(),
                "save" => return "{}".into(),
                _ => {}
            }
            let body = &ask["body"];
            let (mut put, mut deleted, mut got) = (serde_json::Map::new(), serde_json::Map::new(), serde_json::Map::new());
            for d in body["delete"].as_array().into_iter().flatten() {
                let name = d["name"].as_str().unwrap();
                let status = match self.items.get(name) {
                    Some((etag, _)) if etag == d["etag"].as_str().unwrap() => {
                        self.items.remove(name);
                        200
                    }
                    Some(_) => 412,
                    None => 404,
                };
                deleted.insert(name.into(), json!(status));
            }
            for p in body["put"].as_array().into_iter().flatten() {
                let name = p["name"].as_str().unwrap().to_string();
                let ok = match (self.items.get(&name), p["etag"].as_str()) {
                    (None, None) => true,
                    (Some((etag, _)), Some(want)) => etag == want,
                    _ => false,
                };
                if ok {
                    self.made += 1;
                    let etag = format!("\"e{}\"", self.made);
                    self.items.insert(name.clone(), (etag.clone(), p["ics"].as_str().unwrap().into()));
                    put.insert(name, json!({"status": 200, "etag": etag}));
                } else {
                    put.insert(name, json!({"status": 412, "etag": ""}));
                }
            }
            for name in body["get"].as_array().into_iter().flatten() {
                let name = name.as_str().unwrap();
                if let Some((_, ics)) = self.items.get(name) {
                    got.insert(name.into(), json!(ics));
                }
            }
            let items: serde_json::Map<String, Value> = self.items.iter().map(|(n, (e, _))| (n.clone(), json!(e))).collect();
            json!({"items": items, "put": put, "deleted": deleted, "got": got}).to_string()
        }
    }

    fn browser(server: &Arc<Mutex<Server>>) -> MailApp {
        let mailbox = Mailbox::with_local_account("Ann", "ann@example.org");
        let mut services = Services::default();
        let shared = server.clone();
        services.server_calendar = Some(Box::new(move |request: String| {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(Ok(shared.lock().unwrap().answer(&request)));
            rx
        }));
        let mut app = MailApp::new(Session::at(mailbox, 1_800_000_000, 0), services);
        app.autosave = false;
        app
    }

    /// A whole run, now.
    fn sync(app: &mut MailApp) {
        let ctx = egui::Context::default();
        app.mirror.next_at = 0.0;
        for _ in 0..10 {
            app.server_calendar_tick(&ctx);
            if matches!(app.mirror.phase, Phase::Idle) && app.mirror.loaded && app.mirror.next_at > now_ms() {
                return;
            }
        }
        panic!("the run didn't end");
    }

    fn titles(app: &MailApp) -> Vec<String> {
        let mut out: Vec<String> = app.session.mailbox.events.values().map(|e| e.title.clone()).collect();
        out.sort();
        out
    }

    #[test]
    fn two_browsers_keep_one_calendar() {
        let server = Arc::new(Mutex::new(Server::default()));
        let (mut a, mut b) = (browser(&server), browser(&server));
        let start = DateTime::from_timestamp(1_800_100_000, 0);
        let end = DateTime::from_timestamp(1_800_103_600, 0);
        let meeting = Event {
            uid: "meeting-1@example.org".into(),
            title: "Accepted meeting".into(),
            location: "Teams".into(),
            start,
            end,
            reminder_minutes: Some(15),
            ..Default::default()
        };
        let id = a.session.mailbox.add_event(meeting).unwrap();
        sync(&mut a);
        assert_eq!(server.lock().unwrap().items.len(), 1);
        // The other browser gets it, whole: MailCraft's record, since the text says what it said.
        sync(&mut b);
        let there = b.session.mailbox.events.values().next().unwrap().clone();
        assert_eq!((there.title.as_str(), there.location.as_str(), there.start, there.end), ("Accepted meeting", "Teams", start, end));
        assert_eq!(there.reminder_minutes, Some(15));
        assert_eq!(there.uid, "meeting-1@example.org");
        // Nothing goes up again when nothing changed.
        let made = server.lock().unwrap().made;
        sync(&mut a);
        sync(&mut b);
        assert_eq!(server.lock().unwrap().made, made);
        // Changed in one, it comes to the other.
        b.session.mailbox.event_mut(there.id).unwrap().title = "Moved meeting".into();
        b.session.mailbox_changed();
        sync(&mut b);
        sync(&mut a);
        assert_eq!(titles(&a), vec!["Moved meeting".to_string()]);
        // Changed in both at once: the server's wins, and both end alike.
        a.session.mailbox.event_mut(id).unwrap().title = "A's title".into();
        b.session.mailbox.event_mut(there.id).unwrap().title = "B's title".into();
        sync(&mut b);
        sync(&mut a);
        sync(&mut b);
        assert_eq!(titles(&a), titles(&b));
        // An event without a UID gets one and goes up; deleted in one, it goes from the other.
        let lunch = b.session.mailbox.add_event(Event { title: "Lunch".into(), start, end, ..Default::default() }).unwrap();
        sync(&mut b);
        sync(&mut a);
        assert_eq!(titles(&a).len(), 2);
        b.session.mailbox.remove_event(lunch).unwrap();
        sync(&mut b);
        assert_eq!(server.lock().unwrap().items.len(), 1);
        sync(&mut a);
        assert_eq!(titles(&a).len(), 1);
        assert_eq!(titles(&a), titles(&b));
    }

    /// A phone's calendar app: plain iCalendar, without MailCraft's own properties.
    fn phone_ics(uid: &str, title: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Phone//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20270101T000000Z\r\n\
             DTSTART:20270115T150000Z\r\nDTEND:20270115T160000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn a_phone_adds_and_changes_events() {
        let server = Arc::new(Mutex::new(Server::default()));
        let mut a = browser(&server);
        let work = a.session.mailbox.alloc_id();
        a.session.mailbox.calendars.push(mailcraft_model::Calendar { id: work, name: "Work".into(), visible: true, ..Default::default() });
        assert_eq!(a.mirrored_calendars().len(), 2);
        let start = DateTime::from_timestamp(1_800_100_000, 0);
        let end = DateTime::from_timestamp(1_800_103_600, 0);
        let id = a
            .session
            .mailbox
            .add_event(Event { uid: "w1@example.org".into(), title: "Review".into(), calendar: work, start, end, ..Default::default() })
            .unwrap();
        sync(&mut a);
        // Changed on the phone, which kept none of MailCraft's properties: taken, in the same calendar.
        {
            let mut s = server.lock().unwrap();
            s.made += 1;
            let etag = format!("\"e{}\"", s.made);
            s.items.insert(name_of("w1@example.org"), (etag, phone_ics("w1@example.org", "Review, moved")));
        }
        sync(&mut a);
        let e = a.session.mailbox.event(id).unwrap();
        assert_eq!((e.title.as_str(), e.calendar), ("Review, moved", work));
        // Made on the phone (the server names it by its UID): it comes in, once.
        {
            let mut s = server.lock().unwrap();
            s.made += 1;
            let etag = format!("\"e{}\"", s.made);
            s.items.insert(name_of("phone-1"), (etag, phone_ics("phone-1", "Dentist")));
        }
        sync(&mut a);
        sync(&mut a);
        assert_eq!(titles(&a), vec!["Dentist".to_string(), "Review, moved".to_string()]);
        assert_eq!(server.lock().unwrap().items.len(), 2);
    }

    #[test]
    fn folding_keeps_the_value_and_short_lines() {
        let value = "a".repeat(300);
        let text = folded("X-MAILCRAFT-JSON", &value);
        assert!(text.lines().all(|line| line.len() <= FOLD + 1));
        let ics = format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n{text}END:VEVENT\r\nEND:VCALENDAR\r\n");
        let props = properties(&ics);
        assert_eq!(props, vec![("X-MAILCRAFT-JSON".to_string(), value)]);
    }

    #[test]
    fn names_are_sha256_hex() {
        assert_eq!(name_of("abc").len(), 64);
        assert_ne!(name_of("a"), name_of("b"));
        assert_eq!(unb64(&b64("Calendar, mine; ok")).as_deref(), Some("Calendar, mine; ok"));
    }
}
