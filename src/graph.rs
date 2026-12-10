// Microsoft Graph calls and contact resolution.
use crate::auth;
use serde_json::Value;

/// Percent-encode like URLSearchParams (space becomes '+').
pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn graph(method: &str, path: &str, body: Option<Value>, scopes: &[&str]) -> Result<Value, String> {
    // paging hands back absolute @odata.nextLink URLs
    let url = if path.starts_with("https://") { path.to_string() } else { format!("https://graph.microsoft.com/v1.0{path}") };
    let bearer = format!("Bearer {}", auth::token(scopes)?);
    let a = auth::agent();
    let res = match (method, body) {
        ("GET", _) => a.get(&url).header("Authorization", &bearer).header("ConsistencyLevel", "eventual").call(),
        (_, Some(b)) => a.post(&url).header("Authorization", &bearer).send_json(b),
        _ => a.post(&url).header("Authorization", &bearer).send_empty(),
    };
    let mut res = res.map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let text = res.body_mut().read_to_string().map_err(|e| e.to_string())?;
    if status >= 400 {
        return Err(format!("Graph {method} {path} → {status}: {text}"));
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub email: String,
    pub title: String,
}

impl Candidate {
    pub fn show(&self) -> String {
        let t = if self.title.is_empty() { String::new() } else { format!(" - {}", self.title) };
        format!("{} <{}>{t}", self.name, self.email)
    }
}

fn parse_people(v: &Value) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for p in v["value"].as_array().into_iter().flatten() {
        let email = p["scoredEmailAddresses"][0]["address"].as_str().or(p["emailAddresses"][0]["address"].as_str());
        let Some(email) = email else { continue };
        if !seen.insert(email.to_lowercase()) {
            continue;
        }
        let title = ["jobTitle", "department"].iter().filter_map(|k| p[k].as_str()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        out.push(Candidate { name: p["displayName"].as_str().unwrap_or(email).into(), email: email.into(), title });
    }
    out
}

// /me/people is ranked by how much you interact with each person, so the first
// hit is usually the right one even when the name is ambiguous.
pub fn search_people(name: &str) -> Result<Vec<Candidate>, String> {
    let q = enc(name).replace('+', "%20");
    let ranked = parse_people(&graph("GET", &format!("/me/people?$search=%22{q}%22&$top=10"), None, auth::PEOPLE)?);
    let all = merge(ranked, search_directory(name));
    // an exact display-name match wins over longer names that merely contain it
    let exact: Vec<Candidate> = all.iter().filter(|c| c.name.eq_ignore_ascii_case(name.trim())).cloned().collect();
    Ok(if exact.len() == 1 { exact } else { all })
}

/// Your top contacts, ranked by how much you interact with them.
pub fn all_people() -> Result<Vec<Candidate>, String> {
    Ok(parse_people(&graph("GET", "/me/people?$top=500", None, auth::PEOPLE)?))
}

/// Directory users (name + email) matching `name`, via User.ReadBasic.All.
fn search_directory(name: &str) -> Vec<Candidate> {
    let q = enc(name).replace('+', "%20").replace("%22", "");
    let path = format!("/users?$search=%22displayName:{q}%22%20OR%20%22mail:{q}%22&$select=displayName,mail&$top=10");
    graph("GET", &path, None, auth::DIRECTORY).map(|v| parse_users(&v)).unwrap_or_default()
}

fn parse_users(v: &Value) -> Vec<Candidate> {
    v["value"].as_array().into_iter().flatten()
        .filter_map(|u| Some(Candidate { name: u["displayName"].as_str()?.into(), email: u["mail"].as_str().filter(|m| !m.is_empty())?.into(), title: String::new() }))
        .collect()
}

/// The whole company directory (name + email), all pages.
pub fn directory() -> Result<Vec<Candidate>, String> {
    let mut out = vec![];
    let mut next = "/users?$select=displayName,mail&$top=999".to_string();
    loop {
        let v = graph("GET", &next, None, auth::DIRECTORY)?;
        out.extend(parse_users(&v));
        match v["@odata.nextLink"].as_str() {
            Some(n) => next = n.to_string(),
            None => return Ok(out),
        }
    }
}

/// `first` keeps its order and wins on duplicate emails; `rest` is appended.
pub fn merge(first: Vec<Candidate>, rest: Vec<Candidate>) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    first.into_iter().chain(rest).filter(|c| seen.insert(c.email.to_lowercase())).collect()
}

pub fn my_email() -> Result<String, String> {
    let me = graph("GET", "/me", None, auth::FREE_BUSY)?;
    me["mail"].as_str().or(me["userPrincipalName"].as_str()).map(String::from).ok_or("no mailbox address".into())
}

pub const AMBIGUOUS: &str = "Multiple contacts";

pub fn resolve_email(entry: &str) -> Result<String, String> {
    if entry.contains('@') {
        return Ok(entry.into());
    }
    let found = search_people(entry)?;
    match found.len() {
        0 => Err(format!("No contact found matching '{entry}'.")),
        1 => Ok(found[0].email.clone()),
        _ => Err(format!("{AMBIGUOUS} match '{entry}':\n{}", found.iter().map(|c| format!("  {}", c.show())).collect::<Vec<_>>().join("\n"))),
    }
}

/// Comma-separated list where each entry is an email or a name to resolve.
/// Sequential on purpose: a first run may need a device-code login.
pub fn resolve_all(list: &str) -> Result<Vec<String>, String> {
    list.split(',').map(str::trim).filter(|s| !s.is_empty()).map(resolve_email).collect()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Repeat {
    Daily,
    Weekly,
    Biweekly,
    Monthly,
}

impl Repeat {
    pub const ALL: [Repeat; 4] = [Repeat::Daily, Repeat::Weekly, Repeat::Biweekly, Repeat::Monthly];
    pub fn parse(s: &str) -> Result<Repeat, String> {
        Self::ALL.into_iter().find(|r| r.label() == s.trim().to_lowercase()).ok_or(format!("Invalid repeat '{s}', expected daily|weekly|biweekly|monthly"))
    }
    pub fn label(self) -> &'static str {
        match self { Repeat::Daily => "daily", Repeat::Weekly => "weekly", Repeat::Biweekly => "biweekly", Repeat::Monthly => "monthly" }
    }
}

#[derive(Clone, PartialEq)]
pub enum Until {
    Never,
    Count(u32),
    On(chrono::NaiveDate),
}

impl Until {
    /// "" = never, "10" = 10 occurrences, "YYYY-MM-DD" = until that day.
    pub fn parse(s: &str) -> Result<Until, String> {
        let s = s.trim();
        if s.is_empty() { return Ok(Until::Never); }
        if let Ok(n) = s.parse::<u32>() { return if n > 0 { Ok(Until::Count(n)) } else { Err("count must be at least 1".into()) }; }
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map(Until::On).map_err(|_| format!("Invalid end '{s}', expected a count or YYYY-MM-DD"))
    }
}

#[derive(Clone, PartialEq)]
pub struct Recurrence {
    pub repeat: Repeat,
    pub until: Until,
}

/// Outlook refuses a repeat that runs past 6 months, so "never" ends 6 months minus a day out
/// (counted from the start, and never later than the same cap counted from today).
fn never_end(start: chrono::NaiveDate, today: chrono::NaiveDate) -> chrono::NaiveDate {
    let cap = |d: chrono::NaiveDate| d.checked_add_months(chrono::Months::new(6)).unwrap_or(d) - chrono::Duration::days(1);
    cap(start).min(cap(today)).max(start)
}

impl Recurrence {
    pub fn describe(&self) -> String {
        let end = match &self.until { Until::Never => "6 months (Outlook's limit)".into(), Until::Count(n) => format!("{n} times"), Until::On(d) => format!("until {d}") };
        format!("{}, {end}", self.repeat.label())
    }

    fn json(&self, start: chrono::NaiveDate) -> Value {
        let day = start.format("%A").to_string().to_lowercase();
        let nth = ["first", "second", "third", "fourth", "last"][((chrono::Datelike::day(&start) - 1) / 7).min(4) as usize];
        let pattern = match self.repeat {
            Repeat::Daily => serde_json::json!({"type": "daily", "interval": 1}),
            Repeat::Weekly => serde_json::json!({"type": "weekly", "interval": 1, "daysOfWeek": [day]}),
            Repeat::Biweekly => serde_json::json!({"type": "weekly", "interval": 2, "daysOfWeek": [day]}),
            // same weekday of the month as the start: 1st-4th occurrence, or "last" for the 5th
            Repeat::Monthly => serde_json::json!({"type": "relativeMonthly", "interval": 1, "daysOfWeek": [day], "index": nth}),
        };
        let sd = start.to_string();
        let range = match &self.until {
            Until::Never => serde_json::json!({"type": "endDate", "startDate": sd, "endDate": never_end(start, crate::slots::local_now().0).to_string()}),
            Until::Count(n) => serde_json::json!({"type": "numbered", "startDate": sd, "numberOfOccurrences": n}),
            Until::On(d) => serde_json::json!({"type": "endDate", "startDate": sd, "endDate": d.to_string()}),
        };
        serde_json::json!({"pattern": pattern, "range": range})
    }
}

pub struct NewEvent {
    pub title: String,
    pub start: chrono::NaiveDateTime,
    pub end: chrono::NaiveDateTime,
    pub attendees: Vec<String>,
    pub location: Option<String>,
    pub body: Option<String>,
    pub recurrence: Option<Recurrence>,
    pub teams: bool,
    pub room: Option<Room>,
}

/// POST /me/events. Graph mails the invitations the moment the event exists.
pub fn create_event(e: &NewEvent) -> Result<Value, String> {
    let tz = crate::slots::tz_name();
    let mut ev = serde_json::json!({
        "subject": e.title,
        "start": {"dateTime": crate::slots::iso(e.start), "timeZone": tz},
        "end": {"dateTime": crate::slots::iso(e.end), "timeZone": tz},
    });
    if !e.attendees.is_empty() {
        ev["attendees"] = e.attendees.iter().map(|a| serde_json::json!({"emailAddress": {"address": a}, "type": "required"})).collect();
    }
    if let Some(r) = &e.room {
        let a = ev["attendees"].as_array_mut().map(std::mem::take).unwrap_or_default();
        ev["attendees"] = a.into_iter().chain([serde_json::json!({"emailAddress": {"address": r.email, "name": r.name}, "type": "resource"})]).collect();
        ev["location"] = serde_json::json!({"displayName": r.name, "locationEmailAddress": r.email});
    } else if let Some(l) = &e.location {
        ev["location"] = serde_json::json!({"displayName": l});
    }
    if let Some(b) = &e.body {
        ev["body"] = serde_json::json!({"contentType": "text", "content": b});
    }
    if e.teams {
        ev["isOnlineMeeting"] = true.into();
        ev["onlineMeetingProvider"] = "teamsForBusiness".into();
    }
    if let Some(r) = &e.recurrence {
        ev["recurrence"] = r.json(e.start.date());
    }
    graph("POST", "/me/events", Some(ev), auth::WRITE_EVENTS)
}

#[derive(Clone, Debug)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub email: String,
    pub seats: u32,
    pub building: Option<String>,
    pub floor: Option<i64>,
}

/// Building/floor for rooms where the tenant leaves them unset, keyed by Graph room id.
/// A value here wins over Graph's; a room missing from the file uses Graph's data.
const ROOM_OVERRIDES: &str = include_str!("rooms.json");

/// All rooms in the tenant, with the overrides applied.
pub fn all_rooms() -> Result<Vec<Room>, String> {
    let v = graph("GET", "/places/microsoft.graph.room?$top=999", None, auth::PLACES)?;
    let over: Value = serde_json::from_str(ROOM_OVERRIDES).unwrap_or(Value::Null);
    Ok(v["value"].as_array().into_iter().flatten().filter_map(|r| {
        let o = &over[r["id"].as_str().unwrap_or_default()];
        let building = o["building"].as_str().or(r["building"].as_str()).filter(|b| !b.is_empty()).map(String::from);
        Some(Room {
            id: r["id"].as_str()?.into(), name: r["displayName"].as_str()?.into(), email: r["emailAddress"].as_str()?.into(), seats: r["capacity"].as_u64()? as u32,
            building, floor: o["floor"].as_i64().or(r["floorNumber"].as_i64()),
        })
    }).collect())
}

/// Rooms in `building` that seat at least `seats`, minus the excluded room ids.
pub fn fitting(rooms: Vec<Room>, building: &str, seats: u32, excluded: &[String]) -> Vec<Room> {
    rooms.into_iter().filter(|r| r.building.as_deref() == Some(building) && r.seats >= seats && !excluded.contains(&r.id)).collect()
}

/// Booking order: preferred floor first (a preference, not a filter), then smallest.
pub fn by_preference(rooms: &mut [Room], floor: Option<i64>) {
    rooms.sort_by_key(|r| (floor.is_some() && r.floor != floor, r.seats));
}

/// A specific room by id, if it is free for [start, end).
pub fn check_room(id: &str, start: chrono::NaiveDateTime, end: chrono::NaiveDateTime) -> Result<Room, String> {
    let room = all_rooms()?.into_iter().find(|r| r.id == id).ok_or("the chosen room no longer exists")?;
    let sched = get_schedule(&[room.email.clone()], &crate::slots::iso(start), &crate::slots::iso(end))?;
    if sched["value"][0]["availabilityView"].as_str().is_some_and(|v| v.chars().all(|c| c == '0')) { Ok(room) } else { Err(format!("{} is busy at that time", room.name)) }
}

/// The free fitting room for [start, end): preferred floor first (a preference, not a filter), then smallest.
pub fn pick_room(building: &str, seats: u32, floor: Option<i64>, excluded: &[String], start: chrono::NaiveDateTime, end: chrono::NaiveDateTime) -> Result<Room, String> {
    let mut rooms = fitting(all_rooms()?, building, seats, excluded);
    if rooms.is_empty() { return Err(format!("no room in {building} seats {seats}")); }
    by_preference(&mut rooms, floor);
    let sched = get_schedule(&rooms.iter().map(|r| r.email.clone()).collect::<Vec<_>>(), &crate::slots::iso(start), &crate::slots::iso(end))?;
    rooms.into_iter().enumerate()
        .find(|(i, _)| sched["value"][*i]["availabilityView"].as_str().is_some_and(|v| v.chars().all(|c| c == '0')))
        .map(|(_, r)| r).ok_or_else(|| "no room is free at that time".into())
}

/// Per day: the "any of these rooms" view (a slot is free ('0') if some room is, else busy ('2')) and each room's own view.
pub fn room_views(rooms: &[Room], days: &[chrono::NaiveDate], win: (u32, u32)) -> Result<Vec<(chrono::NaiveDate, (String, String, Vec<String>), Vec<(String, String)>)>, String> {
    let slots = ((win.1 - win.0) / crate::slots::SLOT) as usize;
    let per_day = if rooms.is_empty() { days.iter().map(|&d| (d, vec![])).collect() } else {
        range_views(&rooms.iter().map(|r| r.email.clone()).collect::<Vec<_>>(), days, win)?
    };
    Ok(per_day.into_iter().map(|(d, views)| {
        let view: String = (0..slots).map(|i| if views.iter().any(|(_, v, _)| v.chars().nth(i) == Some('0')) { '0' } else { '2' }).collect();
        (d, ("room".to_string(), view, vec![String::new(); slots]), views.into_iter().map(|(id, v, _)| (id, v)).collect())
    }).collect())
}

/// getSchedule for `schedules` over [start, end) (naive local wall-clock).
pub fn get_schedule(schedules: &[String], start: &str, end: &str) -> Result<Value, String> {
    let tz = crate::slots::tz_name();
    graph(
        "POST",
        "/me/calendar/getSchedule",
        Some(serde_json::json!({
            "schedules": schedules,
            "startTime": {"dateTime": start, "timeZone": tz},
            "endTime": {"dateTime": end, "timeZone": tz},
            "availabilityViewInterval": crate::slots::SLOT,
        })),
        auth::FREE_BUSY,
    )
}

/// Local wall-clock time of a Graph dateTimeTimeZone ("UTC" values are converted to the local zone).
fn local_dt(v: &Value) -> Option<chrono::NaiveDateTime> {
    let dt = chrono::NaiveDateTime::parse_from_str(v["dateTime"].as_str()?.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()?;
    if v["timeZone"].as_str() != Some("UTC") { return Some(dt); }
    Some(dt.and_utc().with_timezone(&crate::slots::tz_name().parse::<chrono_tz::Tz>().ok()?).naive_local())
}

/// One title per SLOT from `first` midnight, taken from getSchedule's scheduleItems ("" = no title
/// known: free, or an opaque busy block whose subject Graph hides).
fn slot_titles(sched: &Value, first: chrono::NaiveDate, slots: usize) -> Vec<String> {
    let mut out = vec![String::new(); slots];
    let origin = first.and_hms_opt(0, 0, 0).unwrap();
    let idx = |t: chrono::NaiveDateTime| (t - origin).num_minutes().div_euclid(crate::slots::SLOT as i64);
    for it in sched["scheduleItems"].as_array().into_iter().flatten() {
        let (Some(subject), Some(s), Some(e)) = (it["subject"].as_str().filter(|s| !s.is_empty()), local_dt(&it["start"]), local_dt(&it["end"])) else { continue };
        for i in idx(s).max(0)..(idx(e - chrono::Duration::minutes(1)) + 1).min(slots as i64) {
            out[i as usize] = subject.into();
        }
    }
    out
}

/// One getSchedule call for the whole span (parallel per-day calls get throttled with
/// 429), sliced into each day's working window. Result: (day, [(schedule, view, titles per slot)]).
pub fn range_views(schedules: &[String], days: &[chrono::NaiveDate], win: (u32, u32)) -> Result<Vec<(chrono::NaiveDate, Vec<(String, String, Vec<String>)>)>, String> {
    use crate::slots::SLOT;
    let (first, last) = (*days.first().ok_or("no days")?, *days.last().ok_or("no days")?);
    let r = get_schedule(schedules, &format!("{first}T00:00:00"), &format!("{}T00:00:00", last + chrono::Duration::days(1)))?;
    let per_day = 24 * 60 / SLOT as usize;
    let (a, b) = ((win.0 / SLOT) as usize, (win.1 / SLOT) as usize);
    let total = ((last - first).num_days() as usize + 1) * per_day;
    Ok(days.iter().map(|&d| {
        let off = (d - first).num_days() as usize * per_day;
        let views = r["value"].as_array().into_iter().flatten().map(|v| {
            let full: Vec<char> = v["availabilityView"].as_str().unwrap_or_default().chars().collect();
            let slice: String = full.get(off + a..(off + b).min(full.len())).unwrap_or_default().iter().collect();
            let titles = slot_titles(v, first, total).get(off + a..off + b).unwrap_or_default().to_vec();
            (v["scheduleId"].as_str().unwrap_or_default().to_string(), slice, titles)
        }).collect();
        (d, views)
    }).collect())
}

/// Default subject for a meeting with exactly one other person.
pub fn default_title(chosen: &[Candidate]) -> Option<String> {
    match chosen { [c] => Some(format!("1x1 - {}/Vitaly", c.name)), _ => None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_default() {
        let c = |n: &str| Candidate { name: n.into(), email: String::new(), title: String::new() };
        assert_eq!(default_title(&[c("Dana Levi")]).as_deref(), Some("1x1 - Dana Levi/Vitaly"));
        assert!(default_title(&[]).is_none() && default_title(&[c("a"), c("b")]).is_none());
        let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let s = serde_json::json!({"scheduleItems": [
            {"subject": "Standup", "start": {"dateTime": "2026-12-07T09:30:00.0000000", "timeZone": "Asia/Jerusalem"}, "end": {"dateTime": "2026-12-07T10:30:00.0000000", "timeZone": "Asia/Jerusalem"}},
            {"subject": "", "start": {"dateTime": "2026-12-07T11:00:00.0000000", "timeZone": "Asia/Jerusalem"}, "end": {"dateTime": "2026-12-07T11:30:00.0000000", "timeZone": "Asia/Jerusalem"}}]});
        let t = slot_titles(&s, d, 48);
        assert_eq!((t[19].as_str(), t[20].as_str(), t[21].as_str(), t[22].as_str()), ("Standup", "Standup", "", ""));
    }

    #[test]
    fn recurrence_json() {
        let d = chrono::NaiveDate::from_ymd_opt(2026, 11, 26).unwrap(); // a Thursday
        let r = Recurrence { repeat: Repeat::Biweekly, until: Until::Count(5) }.json(d);
        assert_eq!(r["pattern"]["interval"], 2);
        assert_eq!(r["pattern"]["daysOfWeek"][0], "thursday");
        assert_eq!(r["range"]["numberOfOccurrences"], 5);
        let ymd = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(never_end(ymd(2026, 12, 9), ymd(2026, 12, 9)), ymd(2027, 6, 8)); // the date in Outlook's rejection: before 9 June
        assert_eq!(never_end(ymd(2027, 1, 5), ymd(2026, 12, 9)), ymd(2027, 6, 8)); // later start: still capped from today
        assert_eq!(never_end(ymd(2026, 12, 1), ymd(2026, 12, 9)), ymd(2027, 5, 31)); // earlier start: capped from the start
        let m = Recurrence { repeat: Repeat::Monthly, until: Until::Never }.json(chrono::NaiveDate::from_ymd_opt(2026, 12, 13).unwrap());
        assert_eq!(m["range"]["type"], "endDate");
        assert_eq!((m["pattern"]["index"].as_str(), m["pattern"]["daysOfWeek"][0].as_str()), (Some("second"), Some("sunday")));
        assert!(Until::parse("2026-12-31").is_ok() && Until::parse("0").is_err() && Until::parse("x").is_err());
        assert!(Until::parse("").unwrap() == Until::Never);
    }
}

#[cfg(test)]
mod room_tests {
    #[test]
    fn overrides_file_parses() {
        let v: serde_json::Value = serde_json::from_str(super::ROOM_OVERRIDES).unwrap();
        assert!(v.as_object().unwrap().values().any(|r| r["building"] == "RAANANA" && r["floor"] == 9));
    }
}
