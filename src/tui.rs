// The TUI: meeting details on the left, scheduling assistant (availability grid) on the right.
// Modal like vim: Normal mode jumps to a field with one key, Esc comes back.
use crate::graph::{self, Candidate, NewEvent, Recurrence, Repeat, Room, Until};
use crate::slots::*;
use chrono::{Duration, NaiveDate};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use ratatui_textarea::{TextArea, WrapMode};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration as Wait;

const DEFAULT_LENGTH: u32 = 30; // minutes
const WINDOW: (u32, u32) = (9 * 60, 19 * 60); // local working hours shown
const DAYS_SHOWN: usize = 5;

type DayViews = Vec<(String, String, Vec<String>)>; // (label, availabilityView, title per slot) per schedule

enum Msg {
    People(Result<Vec<Candidate>, String>),
    Rooms(Result<Vec<Room>, String>),
    Directory(Result<Vec<Candidate>, String>),
    Me(Result<String, String>),
    RoomViews(u64, Vec<(NaiveDate, Vec<(String, String)>)>),
    Avail(u64, Result<Vec<(NaiveDate, DayViews)>, String>),
    Sent(Result<String, String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    People,
    Subject,
    Desc,
    Repeat,
    Room,
    Pick,
}

const REPEATS: [Option<Repeat>; 5] = [None, Some(Repeat::Daily), Some(Repeat::Weekly), Some(Repeat::Biweekly), Some(Repeat::Monthly)];

struct App {
    tx: Sender<Msg>,
    mode: Mode,
    people: Vec<Candidate>,
    me: Option<String>,
    query: String,
    pick: usize,
    chosen: Vec<Candidate>,
    length: u32,
    from: NaiveDate,
    cur: (usize, u32), // (day column, start minute)
    title: TextArea<'static>, // single line
    desc: TextArea<'static>,
    repeat: Option<Repeat>,
    teams: bool,
    until: String, // "" = never, "N" = N times, "YYYY-MM-DD" = until
    note: String,
    days: Vec<NaiveDate>,
    avail: Vec<(NaiveDate, DayViews)>,
    gen_: u64,
    loading: bool,
    popup: Option<String>, // modal text; keys are swallowed while it shows
    sending: bool,
    rooms: Vec<Room>, // every room in the tenant, once loaded
    building: Option<String>,
    floor: Option<i64>, // preferred floor (None = any)
    room_avail: Vec<(NaiveDate, Vec<(String, String)>)>, // per day: (room email, availability view)
    sel: (usize, usize), // setup modal: (building index, floor option index)
    pinned: Option<String>, // room id chosen with R; None = automatic
    pick_sel: usize,
    focus_floor: bool,
    room_tab: bool, // setup modal: Rooms tab instead of Location
    room_sel: usize, // Rooms tab cursor
    excluded: Vec<String>, // room ids never booked
    draft: Vec<String>, // exclusions being edited in the modal
    room_on: bool, // book "any room in the list that fits everyone" (default off)
    sent: Option<String>, // summary to print once the success popup is dismissed
}

/// Editable text field (cursor, word jumps, kill/delete keys come from the crate).
fn field() -> TextArea<'static> {
    let mut t = TextArea::default();
    t.set_cursor_line_style(Style::default());
    t.set_placeholder_style(Style::new().fg(Color::DarkGray));
    t.set_wrap_mode(WrapMode::WordOrGlyph);
    t
}

fn text(t: &TextArea) -> String { t.lines().join("\n") }

/// Subject to send: what was typed, else the suggested default.
fn effective_title(typed: &str, default: Option<String>) -> String {
    if typed.trim().is_empty() { default.unwrap_or_default() } else { typed.to_string() }
}

/// Subsequence match; lower score = better, None = no match.
fn fuzzy(q: &str, hay: &str) -> Option<usize> {
    let hay = hay.to_lowercase();
    let qn = q.to_lowercase();
    if !qn.trim().is_empty() && hay.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(qn.trim())) {
        return Some(0);
    }
    let (mut at, mut score) = (0, 0);
    for c in q.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let i = hay[at..].find(c)?;
        score += i;
        at += i + c.len_utf8();
    }
    Some(score)
}

impl App {
    fn new(tx: Sender<Msg>) -> Self {
        let from = local_now().0;
        let mut a = App {
            tx, mode: Mode::Normal, people: vec![], me: None, query: String::new(), pick: 0, chosen: vec![],
            length: DEFAULT_LENGTH, from, cur: (0, WINDOW.0), title: field(), desc: field(), repeat: None, teams: true, until: String::new(), note: String::new(),
            days: vec![], avail: vec![], gen_: 0, loading: true, popup: None, sending: false, rooms: vec![], building: crate::config::building(), room_avail: vec![], sel: (0, 0), pinned: None, pick_sel: 0, focus_floor: false, room_tab: false, room_sel: 0, excluded: crate::config::excluded(), draft: vec![], floor: crate::config::floor(), room_on: false, sent: None,
        };
        a.days = workdays(from, DAYS_SHOWN);
        let t = a.tx.clone();
        thread::spawn(move || { let _ = t.send(Msg::People(graph::all_people())); });
        let t = a.tx.clone();
        thread::spawn(move || { let _ = t.send(Msg::Directory(graph::directory())); });
        let t = a.tx.clone();
        thread::spawn(move || { let _ = t.send(Msg::Me(graph::my_email())); });
        a
    }

    fn matches(&self) -> Vec<&Candidate> {
        let mut m: Vec<(usize, &Candidate)> = self.people.iter()
            .filter(|p| !self.chosen.iter().any(|c| c.email == p.email) && self.me.as_deref().is_none_or(|me| !me.eq_ignore_ascii_case(&p.email)))
            .filter_map(|p| Some((fuzzy(&self.query, &p.name).into_iter().chain(fuzzy(&self.query, &p.email)).min()?, p)))
            .collect();
        m.sort_by_key(|(s, _)| *s); // stable: ties keep Graph's interaction ranking
        m.into_iter().map(|(_, p)| p).collect()
    }

    /// (Re)fetch availability for the shown days; stale replies are dropped by generation.
    fn refresh(&mut self) {
        let Some(me) = self.me.clone() else { return };
        self.gen_ += 1;
        self.loading = true;
        self.days = workdays(self.from, DAYS_SHOWN);
        let (gen_, days, tx) = (self.gen_, self.days.clone(), self.tx.clone());
        let mut sched = vec![me.clone()];
        sched.extend(self.chosen.iter().map(|c| c.email.clone()));
        let pin = self.pinned.as_ref().and_then(|id| self.rooms.iter().find(|r| r.id == *id)).map(|r| r.email.clone());
        let room = self.room_on.then(|| self.building.clone().map(|b| graph::fitting(self.rooms.clone(), &b, self.chosen.len() as u32 + 1, &self.excluded)));
        thread::spawn(move || {
            let label = |e: &str| if e.eq_ignore_ascii_case(&me) { "you".to_string() } else { e.to_string() };
            let r = graph::range_views(&sched, &days, WINDOW)
                .map(|v| v.into_iter().map(|(d, vs)| (d, vs.into_iter().map(|(id, x, t)| (label(&id), x, t)).collect())).collect::<Vec<(NaiveDate, DayViews)>>());
            // "any room" is one more participant: free when some fitting room is free
            let r = match (r, room) {
                (Ok(mut v), Some(Some(rooms))) => graph::room_views(&rooms, &days, WINDOW).map(|rv| {
                    let _ = tx.send(Msg::RoomViews(gen_, rv.iter().map(|(d, _, per)| (*d, per.clone())).collect()));
                    for ((_, views), (_, any, per)) in v.iter_mut().zip(rv) {
                        // a chosen room replaces "any room": the grid follows that room alone
                        let row = pin.as_ref().and_then(|pe| per.iter().find(|(e, _)| e.eq_ignore_ascii_case(pe)))
                            .map(|(_, view)| ("room".to_string(), view.clone(), any.2.clone())).unwrap_or(any);
                        views.push(row);
                    }
                    v
                }),
                (r, _) => r,
            };
            let _ = tx.send(Msg::Avail(gen_, r));
        });
    }

    /// Buildings that have rooms, sorted.
    fn buildings(&self) -> Vec<String> {
        let mut b: Vec<String> = self.rooms.iter().filter_map(|r| r.building.clone()).collect();
        b.sort(); b.dedup();
        b
    }

    /// Floor choices for a building: any, then the floors that have rooms.
    fn floor_opts(&self, building: Option<&String>) -> Vec<Option<i64>> {
        let mut f: Vec<i64> = self.rooms.iter().filter(|r| r.building.as_ref() == building).filter_map(|r| r.floor).collect();
        f.sort(); f.dedup();
        std::iter::once(None).chain(f.into_iter().map(Some)).collect()
    }

    fn fetch_rooms(&self) {
        let t = self.tx.clone();
        thread::spawn(move || { let _ = t.send(Msg::Rooms(graph::all_rooms())); });
    }

    /// Open the building/floor modal, starting from the current choice.
    fn open_setup(&mut self) {
        self.mode = Mode::Room;
        self.focus_floor = false;
        self.room_tab = false;
        self.room_sel = 0;
        self.draft = self.excluded.clone();
        if self.rooms.is_empty() { self.fetch_rooms(); } else { self.init_sel(); }
    }

    fn init_sel(&mut self) {
        let b = self.buildings();
        let bi = b.iter().position(|x| Some(x) == self.building.as_ref()).unwrap_or(0);
        self.sel = (bi, self.floor_opts(b.get(bi)).iter().position(|f| *f == self.floor).unwrap_or(0));
    }

    /// Every room of a building (also the excluded ones), by floor then name.
    fn rooms_of(&self, building: Option<&String>) -> Vec<&Room> {
        let mut v: Vec<&Room> = self.rooms.iter().filter(|r| r.building.as_ref() == building).collect();
        v.sort_by(|a, b| (a.floor, &a.name).cmp(&(b.floor, &b.name)));
        v
    }

    /// Is this room free for the selected slot? None until the availability is loaded.
    fn free_at(&self, email: &str) -> Option<bool> {
        let (_, per) = self.room_avail.iter().find(|(d, _)| *d == self.days[self.cur.0])?;
        let (i, n) = (((self.cur.1 - WINDOW.0) / SLOT) as usize, (self.length / SLOT) as usize);
        let (_, v) = per.iter().find(|(e, _)| e.eq_ignore_ascii_case(email))?;
        Some((i..i + n).all(|j| v.chars().nth(j) == Some('0')))
    }

    /// Rooms to choose from for the selected slot: free ones first, busy ones last, each in booking order.
    fn candidates(&self) -> Vec<(Room, bool)> {
        let Some(b) = self.building.as_ref() else { return vec![] };
        let mut rooms = graph::fitting(self.rooms.clone(), b, self.chosen.len() as u32 + 1, &self.excluded);
        graph::by_preference(&mut rooms, self.floor);
        let (free, busy): (Vec<_>, Vec<_>) = rooms.into_iter().map(|r| { let f = self.free_at(&r.email) == Some(true); (r, f) }).partition(|(_, f)| *f);
        free.into_iter().chain(busy).collect()
    }

    fn chosen_room(&self) -> Option<&Room> {
        self.pinned.as_ref().and_then(|id| self.rooms.iter().find(|r| r.id == *id))
    }

    fn key_pick(&mut self, code: KeyCode) {
        let c = self.candidates();
        match code {
            KeyCode::Down => self.pick_sel = (self.pick_sel + 1).min(c.len()),
            KeyCode::Up => self.pick_sel = self.pick_sel.saturating_sub(1),
            KeyCode::Enter => match self.pick_sel.checked_sub(1).map(|i| &c[i]) {
                None => { self.pinned = None; self.mode = Mode::Normal; self.refresh(); }
                Some((r, true)) => { self.pinned = Some(r.id.clone()); self.mode = Mode::Normal; self.refresh(); }
                Some(_) => self.note = "that room is busy at this time".into(),
            },
            _ => {}
        }
    }

    /// The room that would be booked for the selected slot: None = not known yet, Some(None) = no room free.
    fn room_now(&self) -> Option<Option<Room>> {
        let b = self.building.as_ref().filter(|_| self.room_on)?;
        let (_, per) = self.room_avail.iter().find(|(d, _)| *d == self.days[self.cur.0])?;
        let mut rooms = graph::fitting(self.rooms.clone(), b, self.chosen.len() as u32 + 1, &self.excluded);
        graph::by_preference(&mut rooms, self.floor);
        let (i, n) = (((self.cur.1 - WINDOW.0) / SLOT) as usize, (self.length / SLOT) as usize);
        Some(rooms.into_iter().find(|r| per.iter().any(|(e, v)| e.eq_ignore_ascii_case(&r.email) && (i..i + n).all(|j| v.chars().nth(j) == Some('0')))))
    }

    fn key_room(&mut self, code: KeyCode) {
        let b = self.buildings();
        if b.is_empty() { return; } // still loading
        let step = |i: usize, n: usize| if code == KeyCode::Down { (i + 1).min(n.saturating_sub(1)) } else { i.saturating_sub(1) };
        match code {
            KeyCode::Tab => self.room_tab = !self.room_tab,
            KeyCode::Left | KeyCode::Right if !self.room_tab => self.focus_floor = code == KeyCode::Right,
            KeyCode::Up | KeyCode::Down if self.room_tab => self.room_sel = step(self.room_sel, self.rooms_of(b.get(self.sel.0)).len()),
            KeyCode::Up | KeyCode::Down if self.focus_floor => self.sel.1 = step(self.sel.1, self.floor_opts(b.get(self.sel.0)).len()),
            KeyCode::Up | KeyCode::Down => {
                self.sel.0 = step(self.sel.0, b.len());
                // new building: keep the preferred floor if it has one, else any
                self.sel.1 = self.floor_opts(b.get(self.sel.0)).iter().position(|f| *f == self.floor).unwrap_or(0);
                self.room_sel = 0;
            }
            KeyCode::Char(' ') if self.room_tab => {
                if let Some(id) = self.rooms_of(b.get(self.sel.0)).get(self.room_sel).map(|r| r.id.clone()) {
                    match self.draft.iter().position(|d| *d == id) { Some(i) => { self.draft.remove(i); } None => self.draft.push(id) }
                }
            }
            KeyCode::Enter => {
                self.building = b.get(self.sel.0).cloned();
                self.floor = self.floor_opts(self.building.as_ref()).get(self.sel.1).copied().flatten();
                self.excluded = std::mem::take(&mut self.draft);
                self.pinned = None; // the old choice may be in another building or now excluded
                if let Some(x) = &self.building { crate::config::set_building(x); }
                crate::config::set_floor(self.floor);
                crate::config::set_excluded(&self.excluded);
                self.room_on = true;
                self.mode = Mode::Normal;
                self.refresh();
            }
            _ => {}
        }
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::People(Ok(p)) => self.people = graph::merge(p, std::mem::take(&mut self.people)),
            Msg::People(Err(e)) => self.note = format!("contacts: {e}"),
            Msg::Rooms(Ok(r)) => {
                self.rooms = r;
                if self.mode == Mode::Room { self.init_sel(); } else if self.room_on { self.refresh(); }
            }
            Msg::Rooms(Err(e)) => { self.note = format!("rooms: {e}"); self.mode = Mode::Normal; self.room_on = false; }
            Msg::Directory(Ok(d)) => self.people = graph::merge(std::mem::take(&mut self.people), d),
            Msg::Directory(Err(e)) => self.note = format!("directory: {e}"),
            Msg::Me(Ok(me)) => { self.me = Some(me); self.refresh(); }
            Msg::Me(Err(e)) => { self.note = e; self.loading = false; }
            Msg::RoomViews(g, v) if g == self.gen_ => self.room_avail = v,
            Msg::RoomViews(..) => {}
            Msg::Avail(g, r) if g == self.gen_ => {
                self.loading = false;
                match r { Ok(a) => self.avail = a, Err(e) => self.note = e }
            }
            Msg::Avail(..) => {}
            Msg::Sent(r) => {
                self.sending = false;
                match r {
                    Ok(s) => { self.popup = Some("Sent\n\n(press any key)".into()); self.sent = Some(s); }
                    Err(e) => self.popup = Some(format!("Send failed: {e}\n\n(press any key)")),
                }
            }
        }
    }

    /// Worst tier over `length` for the given day starting at `start`; unknown (no data) = 1.
    fn tier(&self, day: NaiveDate, start: u32, length: u32) -> u8 {
        let Some((_, views)) = self.avail.iter().find(|(d, _)| *d == day) else { return 1 };
        let n = (length / SLOT) as usize;
        let i = ((start - WINDOW.0) / SLOT) as usize;
        let mut t = 0;
        for (_, v, _) in views {
            let v: Vec<char> = v.chars().collect();
            for j in i..i + n { t = t.max(tier_of(v.get(j).copied())); }
        }
        if views.is_empty() { 1 } else { t }
    }

    /// Title of the event holding this slot (yours first), if Graph told us one.
    fn title_at(&self, day: NaiveDate, start: u32) -> Option<&str> {
        let (_, views) = self.avail.iter().find(|(d, _)| *d == day)?;
        let i = ((start - WINDOW.0) / SLOT) as usize;
        views.iter().find_map(|(_, _, t)| t.get(i).map(String::as_str).filter(|s| !s.is_empty()))
    }

    fn key(&mut self, k: KeyEvent) -> Option<Outcome> {
        if self.popup.is_some() {
            if !self.sending { self.popup = None; return self.sent.take().map(Outcome::Sent); }
            return None; // sending: discard keys
        }
        let (code, mods) = (k.code, k.modifiers);
        if mods.contains(KeyModifiers::CONTROL) {
            return match code {
                KeyCode::Char('s') => self.save(),
                KeyCode::Char('c') => Some(Outcome::Quit),
                KeyCode::Char('n') if self.mode == Mode::People => { self.key_people(KeyCode::Down); None }
                KeyCode::Char('p') if self.mode == Mode::People => { self.key_people(KeyCode::Up); None }
                _ if matches!(self.mode, Mode::Subject | Mode::Desc) => { self.edit(k); None }
                _ => None,
            };
        }
        if code == KeyCode::Esc {
            self.query.clear();
            self.mode = Mode::Normal;
            return None;
        }
        match self.mode {
            Mode::Normal => return self.key_normal(code),
            Mode::People => self.key_people(code),
            Mode::Subject => match code {
                KeyCode::Enter => self.mode = Mode::Normal,
                KeyCode::Tab => { let t = text(&self.title); self.title.insert_str(complete_title(&t, graph::default_title(&self.chosen))); }
                _ => self.edit(k),
            },
            Mode::Desc => self.edit(k),
            Mode::Room => self.key_room(code),
            Mode::Pick => self.key_pick(code),
            Mode::Repeat => match code {
                KeyCode::Left | KeyCode::Right => {
                    let i = REPEATS.iter().position(|r| *r == self.repeat).unwrap_or(0);
                    let n = if code == KeyCode::Left { (i + REPEATS.len() - 1) % REPEATS.len() } else { (i + 1) % REPEATS.len() };
                    self.repeat = REPEATS[n];
                }
                KeyCode::Char(c) if c.is_ascii_digit() || c == '-' => self.until.push(c),
                KeyCode::Backspace => { self.until.pop(); }
                KeyCode::Enter => self.mode = Mode::Normal,
                _ => {}
            },
        }
        None
    }

    /// Feed a key to the focused text field. Ctrl-U kills to line start (the crate maps it to undo).
    fn edit(&mut self, k: KeyEvent) {
        let t = if self.mode == Mode::Subject { &mut self.title } else { &mut self.desc };
        if k.code == KeyCode::Char('u') && k.modifiers.contains(KeyModifiers::CONTROL) { t.delete_line_by_head(); } else { t.input(k); }
    }

    fn key_normal(&mut self, code: KeyCode) -> Option<Outcome> {
        match code {
            KeyCode::Char('t') => self.mode = Mode::People,
            KeyCode::Char('s') => self.mode = Mode::Subject,
            KeyCode::Char('d') => self.mode = Mode::Desc,
            KeyCode::Char('r') => self.mode = Mode::Repeat,
            KeyCode::Char('v') => self.teams = !self.teams,
            // first use opens the setup modal; after that p toggles with the remembered choice, P reopens the modal
            KeyCode::Char('p') if self.building.is_none() => self.open_setup(),
            KeyCode::Char('p') => {
                self.room_on = !self.room_on;
                if self.room_on && self.rooms.is_empty() { self.fetch_rooms(); } else { self.refresh(); }
            }
            KeyCode::Char('P') => self.open_setup(),
            KeyCode::Char('R') if self.room_on && !self.loading && !self.room_avail.is_empty() => {
                let c = self.candidates();
                self.pick_sel = self.chosen_room().and_then(|p| c.iter().position(|(r, _)| r.id == p.id)).map_or(0, |i| i + 1);
                self.mode = Mode::Pick;
            }
            KeyCode::Char('R') => self.note = "turn the room on first (p), then wait for it to load".into(),
            KeyCode::Char('x') => if self.chosen.pop().is_some() { self.refresh(); },
            KeyCode::Char('S') => return self.save(),
            KeyCode::Char('q') => return Some(Outcome::Quit),
            KeyCode::Char('+' | '=' | '-') | KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => self.key_slot(code),
            _ => {}
        }
        None
    }

    fn key_people(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char(c) => { self.query.push(c); self.pick = 0; }
            KeyCode::Backspace => {
                if self.query.pop().is_none() && self.chosen.pop().is_some() { self.refresh(); }
                self.pick = 0;
            }
            KeyCode::Down => self.pick = (self.pick + 1).min(self.matches().len().saturating_sub(1)),
            KeyCode::Up => self.pick = self.pick.saturating_sub(1),
            KeyCode::Enter | KeyCode::Tab => {
                let picked = self.matches().get(self.pick).map(|c| (*c).clone());
                if let Some(c) = picked {
                    self.chosen.push(c);
                    self.query.clear();
                    self.pick = 0;
                    self.refresh();
                } else if self.query.contains('@') && !self.chosen.iter().any(|c| c.email.eq_ignore_ascii_case(&self.query)) {
                    // not in your contacts: take a typed address as is
                    self.chosen.push(Candidate { name: self.query.clone(), email: self.query.clone(), title: String::new() });
                    self.query.clear();
                    self.refresh();
                }
                if code == KeyCode::Enter { self.query.clear(); self.mode = Mode::Normal; }
            }
            _ => {}
        }
    }

    fn key_slot(&mut self, code: KeyCode) {
        let (cur, shift) = step(self.cur, code, self.length);
        self.cur = cur;
        match code {
            KeyCode::Char('+' | '=') => self.length = (self.length + SLOT).min(WINDOW.1 - WINDOW.0),
            KeyCode::Char('-') => self.length = self.length.saturating_sub(SLOT).max(SLOT),
            _ => {}
        }
        self.cur.1 = self.cur.1.min(WINDOW.1 - self.length);
        if shift != 0 {
            let from = shift_workday(self.from, shift, local_now().0);
            if from != self.from { self.from = from; self.refresh(); }
        }
    }

    fn save(&mut self) -> Option<Outcome> {
        let title = effective_title(&text(&self.title), graph::default_title(&self.chosen));
        if title.trim().is_empty() {
            self.note = "Enter a subject first (press s)".into();
            return None;
        }
        let recurrence = match self.repeat {
            Some(repeat) => match Until::parse(&self.until) {
                Ok(until) => Some(Recurrence { repeat, until }),
                Err(e) => { self.note = e; return None; }
            },
            None => None,
        };
        let day = self.days[self.cur.0];
        let start = day.and_hms_opt(self.cur.1 / 60, self.cur.1 % 60, 0)?;
        let room = if self.room_on {
            match &self.building {
                Some(b) => Some((b.clone(), self.chosen.len() as u32 + 1, self.pinned.clone())),
                None => { self.note = "rooms not loaded yet".into(); return None; }
            }
        } else { None };
        let floor = self.floor;
        let excluded = self.excluded.clone();
        let mut ev = NewEvent {
            title, start, end: add_minutes(start, self.length),
            attendees: self.chosen.iter().map(|c| c.email.clone()).collect(), location: None, room: None,
            body: Some(text(&self.desc)).filter(|d| !d.trim().is_empty()), recurrence, teams: self.teams,
        };
        let (label, tx) = (format!("{} {}-{}", day, hhmm(self.cur.1), hhmm(self.cur.1 + self.length)), self.tx.clone());
        self.popup = Some(format!("Sending \"{}\"...", ev.title));
        self.sending = true;
        thread::spawn(move || {
            // pick the room now, for the final slot, so a room taken since the grid loaded is not double-booked
            if let Some((building, seats, pinned)) = room {
                let r = match pinned {
                    Some(id) => graph::check_room(&id, ev.start, ev.end),
                    None => graph::pick_room(&building, seats, floor, &excluded, ev.start, ev.end),
                };
                match r {
                    Ok(r) => ev.room = Some(r),
                    Err(e) => { let _ = tx.send(Msg::Sent(Err(e))); return; }
                }
            }
            let r = graph::create_event(&ev).map(|r| format!(
                "Created event: {}\n  Room:    {}\n  Invited: {}\n  When:    {} ({}){}{}",
                ev.title, ev.room.as_ref().map_or("(none)".into(), |r| format!("{} ({} seats)", r.name, r.seats)), if ev.attendees.is_empty() { "(none)".into() } else { ev.attendees.join(", ") },
                label, tz_name(),
                ev.recurrence.as_ref().map(|r| format!("\n  Repeat:  {}", r.describe())).unwrap_or_default(),
                r["onlineMeeting"]["joinUrl"].as_str().map(|u| format!("\n  Teams:   {u}")).unwrap_or_default() + "\n  Web URL: " + r["webLink"].as_str().unwrap_or_default()
            ));
            let _ = tx.send(Msg::Sent(r));
        });
        None
    }

    fn draw(&mut self, f: &mut Frame) {
        let [body, bar] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(f.area());
        let [left, right] = Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).areas(body);
        self.draw_meeting(f, left);
        f.render_widget(Paragraph::new(self.grid_lines(right.width.saturating_sub(2) as usize)).block(panel("Scheduling assistant", self.mode == Mode::Normal)), right);
        let line = if self.note.is_empty() { shortcut_bar(self.mode) } else { Line::styled(format!(" {}", self.note), Style::new().fg(Color::Yellow)) };
        f.render_widget(Paragraph::new(line), bar);
        if self.mode == Mode::Room { self.draw_room_modal(f); }
        if self.mode == Mode::Pick { self.draw_pick_modal(f); }
        if let Some(text) = &self.popup {
            const SPIN: [&str; 4] = ["|", "/", "-", "\\"];
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            let text = if self.sending { format!("{} {text}", SPIN[(ms / 100 % 4) as usize]) } else { text.clone() };
            let [_, mid, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(text.lines().count() as u16 + 2), Constraint::Fill(1)]).areas(f.area());
            let [_, area, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Percentage(60), Constraint::Fill(1)]).areas(mid);
            f.render_widget(Clear, area);
            f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }).block(panel(if self.sending { "Sending" } else { "Send" }, true)), area);
        }
    }

    /// Choose a specific room for the selected slot: Automatic first, free rooms, then busy ones.
    fn draw_pick_modal(&self, f: &mut Frame) {
        const VISIBLE: usize = 8;
        let full = f.area();
        f.buffer_mut().set_style(full, Style::new().add_modifier(Modifier::DIM));
        let c = self.candidates();
        let [_, mid, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(VISIBLE as u16 + 8), Constraint::Fill(1)]).areas(full);
        let [_, area, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Percentage(70), Constraint::Fill(1)]).areas(mid);
        let block = panel("Choose room", true);
        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.render_widget(block, area);
        let [head, _, body, _, foot] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        let dim = Style::new().fg(Color::DarkGray);
        let day = self.days[self.cur.0];
        f.render_widget(Paragraph::new(Line::styled(format!("{}, {} {}-{}, {} people", self.building.clone().unwrap_or_default(), day_label(day), hhmm(self.cur.1), hhmm(self.cur.1 + self.length), self.chosen.len() + 1), dim)), head);
        let current = self.chosen_room().map(|r| r.id.clone());
        let auto = c.iter().find(|(_, free)| *free).map(|(r, _)| r.id.clone());
        let mut l = vec![Line::styled(format!("  {:<28} {:>5} {:>6}", "Room", "Floor", "Seats"), dim)];
        let start = if self.pick_sel < VISIBLE { 0 } else { self.pick_sel + 1 - VISIBLE };
        let rows = std::iter::once(None).chain(c.iter().map(Some));
        for (i, row) in rows.enumerate().skip(start).take(VISIBLE) {
            let mut spans = match row {
                None => vec![Span::raw(format!("{} Automatic (best fit)", if current.is_none() { "●" } else { " " }))],
                Some((r, free)) => vec![
                    Span::raw(format!("{} {:<28} {:>5} {:>6}   ", if current.as_ref() == Some(&r.id) { "●" } else { " " }, r.name, r.floor.map_or(String::new(), |x| x.to_string()), r.seats)),
                    Span::styled(if *free { "free" } else { "busy" }, Style::new().fg(if *free { Color::Green } else { Color::Red })),
                    Span::styled(if auto.as_ref() == Some(&r.id) { "   auto pick" } else { "" }, dim),
                ],
            };
            if i == self.pick_sel { for sp in &mut spans { sp.style = Style::new().bg(Color::DarkGray).fg(Color::White).patch(sp.style); } }
            l.push(Line::from(spans));
        }
        let below = (c.len() + 1).saturating_sub(start + VISIBLE);
        if below > 0 { l.push(Line::styled(format!("  ... {below} more below"), dim)); }
        f.render_widget(Paragraph::new(l), body);
        let key = Style::new().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
        let mut spans = vec![];
        for (k, d) in keys(Mode::Pick) {
            spans.push(Span::styled(format!(" {k} "), key));
            spans.push(Span::styled(format!(" {d}  "), Style::new().fg(Color::Gray)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), foot);
    }

    /// Room setup over the dimmed screen: Location tab (building / preferred floor listboxes) and Rooms tab (exclusions).
    fn draw_room_modal(&self, f: &mut Frame) {
        const VISIBLE: usize = 10;
        let full = f.area();
        f.buffer_mut().set_style(full, Style::new().add_modifier(Modifier::DIM));
        let b = self.buildings();
        let opts = self.floor_opts(b.get(self.sel.0));
        let rooms = self.rooms_of(b.get(self.sel.0));
        let rows = if self.room_tab { VISIBLE + 3 } else { b.len().max(opts.len()).max(1) + 1 } as u16;
        let [_, mid, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(rows + 6), Constraint::Fill(1)]).areas(full);
        let [_, area, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Percentage(70), Constraint::Fill(1)]).areas(mid);
        let block = panel("Room", true);
        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.render_widget(block, area);
        let [tabs, _, body, _, foot] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        let dim = Style::new().fg(Color::DarkGray);
        let chip = Style::new().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
        let rooms_label = format!(" Rooms ({} excluded) ", self.draft.len());
        let (loc, rm) = if self.room_tab { (Span::styled(" Location  ", dim), Span::styled(rooms_label, chip)) } else { (Span::styled(" Location ", chip), Span::styled(format!("  {}", rooms_label.trim()), dim)) };
        f.render_widget(Paragraph::new(Line::from(vec![loc, rm])), tabs);
        let tab_keys: &[(&str, &str)] = if self.room_tab { &[("Up/Down", "select"), ("Space", "include/exclude"), ("Tab", "switch tab"), ("Enter", "ok"), ("Esc", "cancel")] }
            else { &[("Up/Down", "select"), ("Left/Right", "building/floor"), ("Tab", "switch tab"), ("Enter", "ok"), ("Esc", "cancel")] };
        let mut spans = vec![];
        for (k, d) in tab_keys {
            spans.push(Span::styled(format!(" {k} "), chip));
            spans.push(Span::styled(format!(" {d}  "), Style::new().fg(Color::Gray)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), foot);
        if b.is_empty() { f.render_widget(Paragraph::new(Line::styled("loading rooms...", dim)), body); return; }
        if self.room_tab {
            let name = b.get(self.sel.0).cloned().unwrap_or_default();
            let mut l = vec![Line::styled(format!("{name} - {} rooms", rooms.len()), Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)), Line::styled(format!("    {:<30} {:>5} {:>6}", "Room", "Floor", "Seats"), dim)];
            let start = if self.room_sel < VISIBLE { 0 } else { self.room_sel + 1 - VISIBLE };
            for (i, r) in rooms.iter().enumerate().skip(start).take(VISIBLE) {
                let off = self.draft.contains(&r.id);
                let text = format!("[{}] {:<30} {:>5} {:>6}", if off { " " } else { "x" }, r.name, r.floor.map_or(String::new(), |x| x.to_string()), r.seats);
                let mut spans = vec![Span::raw(text), Span::styled(if off { "   excluded" } else { "" }, Style::new().fg(Color::LightRed))];
                let st = if i == self.room_sel { Style::new().bg(Color::DarkGray).fg(Color::White) } else if off { dim } else { Style::new() };
                for sp in &mut spans { sp.style = st.patch(sp.style); }
                l.push(Line::from(spans));
            }
            let below = rooms.len().saturating_sub(start + VISIBLE);
            if below > 0 { l.push(Line::styled(format!("    ... {below} more below"), dim)); }
            f.render_widget(Paragraph::new(l), body);
            return;
        }
        let [lc, rc] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(body);
        let list = |title: &str, items: Vec<String>, sel: usize, focused: bool| {
            let mut l = vec![Line::styled(title.to_string(), Style::new().fg(if focused { Color::Cyan } else { Color::DarkGray }).add_modifier(Modifier::BOLD))];
            for (i, it) in items.into_iter().enumerate() {
                l.push(match (i == sel, focused) {
                    (true, true) => Line::styled(format!("  {it}"), Style::new().bg(Color::DarkGray).fg(Color::White)),
                    (true, false) => Line::styled(format!("> {it}"), Style::new().fg(Color::Gray)),
                    _ => Line::styled(format!("  {it}"), if focused { Style::new() } else { dim }),
                });
            }
            l
        };
        f.render_widget(Paragraph::new(list("Building", b.clone(), self.sel.0, !self.focus_floor)), lc);
        f.render_widget(Paragraph::new(list("Preferred floor", opts.iter().map(|o| o.map_or("any floor".to_string(), |x| x.to_string())).collect(), self.sel.1, self.focus_floor)), rc);
    }

    /// Meeting panel: text above the subject, the subject field, text up to the description label, the description field.
    fn draw_meeting(&mut self, f: &mut Frame, area: ratatui::layout::Rect) {
        let block = panel("Meeting", false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        for (t, on) in [(&mut self.title, self.mode == Mode::Subject), (&mut self.desc, self.mode == Mode::Desc)] {
            t.set_cursor_style(if on { Style::new().add_modifier(Modifier::REVERSED) } else { Style::default() });
        }
        self.title.set_placeholder_text(graph::default_title(&self.chosen).unwrap_or_default());
        let (top, mid) = self.meeting_lines();
        let rows = |l: &[Line]| l.iter().map(|x| x.width().div_ceil(inner.width.max(1) as usize).max(1) as u16).sum::<u16>();
        let [a, subj, b, desc] = Layout::vertical([Constraint::Length(rows(&top)), Constraint::Length(1), Constraint::Length(rows(&mid)), Constraint::Min(1)]).areas(inner);
        let indent = |r: ratatui::layout::Rect| ratatui::layout::Rect { x: r.x + 2, width: r.width.saturating_sub(2), ..r };
        f.render_widget(Paragraph::new(top).wrap(Wrap { trim: false }), a);
        f.render_widget(&self.title, indent(subj));
        f.render_widget(Paragraph::new(mid).wrap(Wrap { trim: false }), b);
        f.render_widget(&self.desc, indent(desc));
    }

    /// (lines up to and including the "[s] Subject" label, lines from after the subject through the "[d] Description" label)
    fn meeting_lines(&self) -> (Vec<Line<'_>>, Vec<Line<'_>>) {
        let hl = |on: bool| Style::new().fg(if on { Color::Cyan } else { Color::Magenta }).add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let cursor = |on: bool| Span::styled(if on { "_" } else { "" }, Style::new().fg(Color::Cyan));
        let m = self.mode;
        let mut l = vec![Line::styled("[t] To", hl(m == Mode::People))];
        for c in &self.chosen { l.push(Line::from(format!("  {} <{}>", c.name, c.email))); }
        if m == Mode::People {
            l.push(Line::from(vec![Span::raw(format!("  > {}", self.query)), cursor(true)]));
            if self.people.is_empty() { l.push(Line::styled("    loading contacts...", dim)); }
            for (n, c) in self.matches().into_iter().take(6).enumerate() {
                let st = if n == self.pick { Style::new().bg(Color::DarkGray) } else { Style::new() };
                l.push(Line::styled(format!("    {} <{}>", c.name, c.email), st));
            }
        } else if self.chosen.is_empty() {
            l.push(Line::styled("  (nobody yet)", dim));
        }
        l.push(Line::raw(""));
        l.push(Line::styled("[s] Subject", hl(m == Mode::Subject)));
        let top = std::mem::take(&mut l);
        l.push(Line::raw(""));
        let day = self.days[self.cur.0];
        l.push(Line::styled("When", hl(false)));
        l.push(Line::styled(format!("  {} {}-{}  ({} min, +/- length, search from {})", day_label(day), hhmm(self.cur.1), hhmm(self.cur.1 + self.length), self.length, self.from), Style::new().fg(Color::White).add_modifier(Modifier::BOLD)));
        l.push(Line::raw(""));
        l.push(Line::from(vec![Span::styled("[v] Video Meeting (Teams)  ", hl(false)), Span::styled(if self.teams { "on" } else { "off" }, Style::new().fg(if self.teams { Color::Green } else { Color::DarkGray }))]));
        l.push(Line::raw(""));
        let room_hdr = match (self.room_on, &self.building) {
            (false, _) => "off".to_string(),
            (true, Some(n)) => format!("{n}, {}, {} people", self.floor.map_or("any floor".to_string(), |f| format!("floor {f}")), self.chosen.len() + 1),
            (true, None) => "loading rooms...".into(),
        };
        l.push(Line::from(vec![Span::styled("[p] Room  ", hl(m == Mode::Room)), Span::styled(room_hdr, Style::new().fg(if self.room_on { Color::Green } else { Color::DarkGray })),
            Span::styled(if self.room_on && self.loading && !self.rooms.is_empty() { "  loading rooms..." } else { "" }, Style::new().fg(Color::Yellow))]));
        if self.room_on && !self.loading {
            let chosen = self.chosen_room().map(|r| (r.name.clone(), r.seats, self.free_at(&r.email)));
            l.push(match (chosen, self.room_now()) {
                (Some((n, _, Some(false))), _) => Line::styled(format!("  {n} is busy at this time  (chosen)"), Style::new().fg(Color::Red)),
                (Some((n, seats, _)), _) => Line::styled(format!("  {n}, {seats} seats  (chosen)"), Style::new().fg(Color::Green)),
                (None, r) => match r {
                    Some(Some(r)) => Line::styled(format!("  {}, {} seats", r.name, r.seats), Style::new().fg(Color::Green)),
                    Some(None) => Line::styled("  no room free at this time", Style::new().fg(Color::Red)),
                    None => Line::styled("  ...", dim),
                },
            });
        }
        if self.room_on { l.push(Line::styled("  [R] other rooms  [P] building/floor", dim)); }
        l.push(Line::raw(""));
        l.push(Line::styled("[r] Repeat", hl(m == Mode::Repeat)));
        let rep = match self.repeat {
            None => "none".to_string(),
            Some(r) => format!("{}, ends: {}", r.label(), if self.until.is_empty() { "6 months (Outlook's limit)".into() } else { self.until.clone() }),
        };
        l.push(Line::from(vec![Span::raw(format!("  {rep}")), cursor(m == Mode::Repeat)]));
        if m == Mode::Repeat { l.push(Line::styled("  left/right: kind. type N (times) or YYYY-MM-DD, blank = 6 months", dim)); }
        l.push(Line::raw(""));
        l.push(Line::styled("[d] Description", hl(m == Mode::Desc)));
        (top, l)
    }

    fn grid_lines(&self, width: usize) -> Vec<Line<'static>> {
        let w = col_width(width);
        let today = local_now().0;
        let mut l = vec![Line::from(
            std::iter::once(Span::raw("       "))
                .chain(self.days.iter().map(|&d| day_header(d, today, w)).flat_map(|h| [h, Span::raw(" ")]))
                .collect::<Vec<_>>(),
        )];
        for m in (WINDOW.0..WINDOW.1).step_by(SLOT as usize) {
            let mut spans = vec![Span::styled(format!("{}  ", hhmm(m)), Style::new().fg(Color::DarkGray))];
            for (c, &d) in self.days.iter().enumerate() {
                let tier = self.tier(d, m, SLOT);
                let (txt, color) = match (tier, self.title_at(d, m)) {
                    (0, _) => ("free".to_string(), Color::Green),
                    (t, Some(title)) => (title.chars().take(w).collect(), if t == 1 { Color::Yellow } else { Color::Red }),
                    (1, None) => ("tentative".into(), Color::Yellow),
                    _ => ("busy".into(), Color::Red),
                };
                let txt = format!("{txt:<w$}");
                let mut st = Style::new().fg(color);
                if c == self.cur.0 && m >= self.cur.1 && m < self.cur.1 + self.length {
                    st = st.bg(Color::Blue).fg(Color::White).add_modifier(Modifier::BOLD);
                }
                spans.push(Span::styled(txt, st));
                spans.push(Span::raw(" "));
            }
            l.push(Line::from(spans));
        }
        l.push(Line::raw(""));
        let day = self.days[self.cur.0];
        let t = self.tier(day, self.cur.1, self.length) as usize;
        let status = if self.loading { "loading availability..." } else { ["everyone free", "someone tentative/unknown", "conflict"][t] };
        l.push(Line::styled(format!("Selected {} {}: {status}", day.format("%a %d"), hhmm(self.cur.1)), Style::new().fg([Color::Green, Color::Yellow, Color::Red][t])));
        l
    }
}

enum Outcome {
    Quit,
    Sent(String),
}

fn keys(m: Mode) -> &'static [(&'static str, &'static str)] {
    match m {
        Mode::Normal => &[("t", "to"), ("s", "subject"), ("d", "description"), ("r", "repeat"), ("v", "video meeting on/off"), ("p", "room on/off"), ("P", "room building/floor"), ("R", "other rooms"), ("x", "drop last person"), ("Arrows", "move in schedule, past the edge = next/prev day"), ("+/-", "length"), ("S", "send"), ("q", "quit")],
        Mode::People => &[("type", "search"), ("Up/Down", "pick"), ("Enter", "select and done"), ("Tab", "select and add another"), ("Bksp", "remove last"), ("Esc", "done")],
        Mode::Subject => &[("type", "subject"), ("Opt+Left/Right", "word"), ("Opt+Bksp/Ctrl-W", "del word"), ("Ctrl-U/K", "kill line"), ("Tab", "use suggestion"), ("Enter/Esc", "done")],
        Mode::Desc => &[("type", "description"), ("Opt+Left/Right", "word"), ("Opt+Bksp/Ctrl-W", "del word"), ("Ctrl-U/K", "kill line"), ("Enter", "newline"), ("Esc", "done")],
        Mode::Room => &[("Up/Down", "select"), ("Tab", "switch tab"), ("Enter", "ok"), ("Esc", "cancel")],
        Mode::Pick => &[("Up/Down", "select"), ("Enter", "choose"), ("Esc", "cancel")],
        Mode::Repeat => &[("Left/Right", "kind"), ("type", "end"), ("Enter/Esc", "done")],
    }
}

/// Width of one day column (without its 1-char gap) for a grid panel `width` chars wide:
/// 7 chars of time labels, DAYS_SHOWN columns; never below the old 10 so narrow terminals just clip.
fn col_width(width: usize) -> usize {
    (width.saturating_sub(7) / DAYS_SHOWN).saturating_sub(1).max(10)
}

/// One arrow/length keypress on the cursor (day column, start minute).
/// Returns the new cursor and a day shift (-1/0/+1) when the move ran off the first/last day.
fn step(cur: (usize, u32), code: KeyCode, length: u32) -> ((usize, u32), i32) {
    let last = WINDOW.1 - length; // latest start minute
    let (mut c, mut t) = cur;
    let mut shift = 0;
    match code {
        KeyCode::Left if c == 0 => shift = -1,
        KeyCode::Left => c -= 1,
        KeyCode::Right if c == DAYS_SHOWN - 1 => shift = 1,
        KeyCode::Right => c += 1,
        KeyCode::Up if t > WINDOW.0 => t -= SLOT,
        KeyCode::Up => { t = last; if c == 0 { shift = -1 } else { c -= 1 } }
        KeyCode::Down if t < last => t += SLOT,
        KeyCode::Down => { t = WINDOW.0; if c == DAYS_SHOWN - 1 { shift = 1 } else { c += 1 } }
        _ => {}
    }
    ((c, t), shift)
}

/// Tab in Subject: adopt the suggestion only when the field is empty.
fn complete_title(title: &str, suggestion: Option<String>) -> String {
    match suggestion {
        Some(d) if title.is_empty() => d,
        _ => title.to_string(),
    }
}

/// `from` moved by one shown (non-weekend) day, never before the first workday on or after `today`.
fn shift_workday(from: NaiveDate, dir: i32, today: NaiveDate) -> NaiveDate {
    let mut d = from;
    loop {
        d += Duration::days(dir as i64);
        if workdays(d, 1)[0] == d { return d.max(workdays(today, 1)[0]) }
    }
}

/// Column header; today gets a marker and an accent background.
fn day_header(d: NaiveDate, today: NaiveDate, width: usize) -> Span<'static> {
    let (label, style) = if d == today {
        (format!("● {}", d.format("%a %d")), Style::new().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD))
    } else {
        (d.format("%a %d").to_string(), Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD))
    };
    let pad = width.saturating_sub(Span::raw(label.clone()).width());
    Span::styled(label + &" ".repeat(pad), style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_cross_days() {
        let last = DAYS_SHOWN - 1;
        assert_eq!(step((0, WINDOW.0), KeyCode::Left, 30), ((0, WINDOW.0), -1));
        assert_eq!(step((last, 600), KeyCode::Right, 30), ((last, 600), 1));
        assert_eq!(step((2, WINDOW.0), KeyCode::Up, 30), ((1, WINDOW.1 - 30), 0));
        assert_eq!(step((2, WINDOW.1 - 30), KeyCode::Down, 30), ((3, WINDOW.0), 0));
        assert_eq!(step((last, WINDOW.1 - 60), KeyCode::Down, 60), ((last, WINDOW.0), 1));
        assert_eq!(step((0, WINDOW.0), KeyCode::Up, 30), ((0, WINDOW.1 - 30), -1));
        assert_eq!(step((1, 600), KeyCode::Down, 30), ((1, 600 + SLOT), 0));
    }

    #[test]
    fn empty_subject_sends_default() {
        assert_eq!(effective_title("  ", Some("Sync".into())), "Sync");
        assert_eq!(effective_title("Mine", Some("Sync".into())), "Mine");
        assert_eq!(effective_title("", None), "");
    }

    #[test]
    fn fields_join_lines() {
        let mut t = field();
        t.insert_str("a\nb");
        assert_eq!(text(&t), "a\nb");
    }

    #[test]
    fn room_modal_lists_buildings_and_floors() {
        let room = |b: &str, f: i64| Room { id: format!("{b}{f}"), name: format!("{b}-{f}"), email: format!("{b}{f}@x"), seats: 6, building: Some(b.into()), floor: Some(f) };
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(tx);
        app.rooms = vec![room("RAANANA", 9), room("RAANANA", 10), room("TLV", 21)];
        app.excluded.clear(); // App::new reads the real config
        app.open_setup();
        app.key_room(KeyCode::Down); // building TLV
        assert_eq!(app.floor_opts(app.buildings().get(app.sel.0)), vec![None, Some(21)]);
        app.key_room(KeyCode::Right);
        app.key_room(KeyCode::Down); // floor 21
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Preferred floor") && screen.contains("RAANANA") && screen.contains("21"));
        app.key_room(KeyCode::Tab); // Rooms tab
        app.key_room(KeyCode::Char(' ')); // exclude the only TLV room
        assert_eq!(app.draft, vec!["TLV21".to_string()]);
        term.draw(|f| app.draw(f)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Rooms (1 excluded)") && screen.contains("excluded"));
        app.key_room(KeyCode::Enter);
        assert_eq!((app.building.as_deref(), app.floor, app.room_on, app.excluded.len()), (Some("TLV"), Some(21), true, 1));
        assert!(graph::fitting(app.rooms.clone(), "TLV", 1, &app.excluded).is_empty());
    }

    #[test]
    fn choose_room_lists_busy_last_and_pins_free() {
        let room = |n: &str, seats: u32| Room { id: n.into(), name: n.into(), email: format!("{n}@x"), seats, building: Some("B".into()), floor: Some(9) };
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(tx);
        app.rooms = vec![room("small", 2), room("mid", 4), room("big", 8)];
        app.building = Some("B".into());
        app.room_on = true;
        app.loading = false;
        let busy = "2".repeat(20);
        let free = "0".repeat(20);
        app.room_avail = vec![(app.days[0], vec![("small@x".into(), busy), ("mid@x".into(), free.clone()), ("big@x".into(), free)])];
        let names: Vec<String> = app.candidates().into_iter().map(|(r, f)| format!("{}:{f}", r.name)).collect();
        assert_eq!(names, ["mid:true", "big:true", "small:false"]); // free first (smallest first), busy last
        app.key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE));
        assert!(app.mode == Mode::Pick);
        for _ in 0..3 { app.key_pick(KeyCode::Down); } // the busy room
        app.key_pick(KeyCode::Enter);
        assert!(app.pinned.is_none() && app.mode == Mode::Pick);
        app.key_pick(KeyCode::Up);
        app.key_pick(KeyCode::Up); // "big"... then "mid"
        app.key_pick(KeyCode::Enter);
        assert_eq!(app.pinned.as_deref(), Some("mid"));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("(chosen)"));
    }

    #[test]
    fn tab_completes_only_empty() {
        assert_eq!(complete_title("", Some("1x1 - A".into())), "1x1 - A");
        assert_eq!(complete_title("x", Some("1x1 - A".into())), "x");
        assert_eq!(complete_title("", None), "");
    }

    #[test]
    fn widths() {
        assert_eq!(col_width(0), 10);
        assert_eq!(col_width(60), 10);
        assert_eq!(col_width(167), 31);
    }

    #[test]
    fn shift_skips_weekend() {
        let sun = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap(); // Sunday
        let thu = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let long_ago = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert_eq!(shift_workday(sun, -1, long_ago), thu);
        assert_eq!(shift_workday(thu, 1, long_ago), sun);
    }

    #[test]
    fn shift_stops_at_today() {
        let sun = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let fri = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        assert_eq!(shift_workday(sun, -1, sun), sun);
        assert_eq!(shift_workday(sun, -1, fri), sun); // today is Friday: first shown day is Sunday
        assert_eq!(shift_workday(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(), -1, sun), sun);
    }
}

fn shortcut_bar(m: Mode) -> Line<'static> {
    let key = Style::new().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
    let (tag, bg) = match m { Mode::Normal => (" NORMAL ", Color::Blue), _ => (" INSERT ", Color::Green) };
    let mut spans = vec![Span::styled(tag, Style::new().fg(Color::Black).bg(bg).add_modifier(Modifier::BOLD)), Span::raw(" ")];
    for (k, d) in keys(m) {
        spans.push(Span::styled(format!(" {k} "), key));
        spans.push(Span::styled(format!(" {d}  "), Style::new().fg(Color::Gray)));
    }
    Line::from(spans)
}

fn panel(title: &str, active: bool) -> Block<'_> {
    Block::bordered().title(Span::styled(format!(" {title} "), Style::new().fg(if active { Color::Cyan } else { Color::Gray }).add_modifier(Modifier::BOLD))).border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if active { Color::Cyan } else { Color::DarkGray }))
}

fn event_loop(term: &mut DefaultTerminal, app: &mut App, rx: &Receiver<Msg>) -> std::io::Result<Outcome> {
    loop {
        while let Ok(m) = rx.try_recv() { app.on_msg(m); }
        term.draw(|f| app.draw(f))?;
        if event::poll(Wait::from_millis(100))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            app.note.clear();
            if let Some(o) = app.key(k) { return Ok(o); }
        }
    }
}

pub fn run() -> Result<(), String> {
    // Warm the token before taking over the terminal: a first run may need a
    // device-code login, whose prompt has to be visible.
    crate::auth::token(crate::auth::FREE_BUSY)?;
    crate::auth::token(crate::auth::PEOPLE)?;
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(tx);
    let mut term = ratatui::init();
    let r = event_loop(&mut term, &mut app, &rx);
    ratatui::restore();
    match r.map_err(|e| e.to_string())? {
        Outcome::Sent(s) => println!("{s}"),
        Outcome::Quit => {}
    }
    Ok(())
}
