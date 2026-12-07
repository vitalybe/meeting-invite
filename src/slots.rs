// Time helpers and free-slot search (shared by free-slots and the TUI).
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Timelike, Utc, Weekday};
use chrono_tz::Tz;

pub const SLOT: u32 = 30; // getSchedule granularity, minutes

pub fn tz_name() -> String {
    std::env::var("OUTLOOK_CALENDAR_TZ").ok().filter(|v| !v.is_empty()).unwrap_or("Asia/Jerusalem".into())
}

pub fn local_now() -> (NaiveDate, u32) {
    let n = Utc::now().with_timezone(&tz_name().parse::<Tz>().unwrap_or(chrono_tz::Asia::Jerusalem));
    (n.date_naive(), n.hour() * 60 + n.minute())
}

pub fn parse_datetime(input: &str) -> Result<NaiveDateTime, String> {
    NaiveDateTime::parse_from_str(input, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(input, "%Y-%m-%dT%H:%M"))
        .map_err(|_| format!("Invalid datetime: '{input}'. Expected 'YYYY-MM-DD HH:MM'."))
}

pub fn iso(dt: NaiveDateTime) -> String {
    dt.format("%Y-%m-%dT%H:%M:00").to_string()
}

// Wall-clock arithmetic is enough: Graph takes (dateTime + timeZone) and computes the instant.
pub fn add_minutes(dt: NaiveDateTime, m: u32) -> NaiveDateTime {
    dt + Duration::minutes(m as i64)
}

pub fn parse_duration(input: &str) -> Result<u32, String> {
    let bad = || format!("Invalid duration: '{input}'. Expected minutes or 'HH:MM'.");
    if input.len() <= 3 && input.bytes().all(|b| b.is_ascii_digit()) && !input.is_empty() {
        return input.parse().map_err(|_| bad());
    }
    let (h, m) = input.split_once(':').ok_or_else(bad)?;
    Ok(h.parse::<u32>().map_err(|_| bad())? * 60 + m.parse::<u32>().map_err(|_| bad())?)
}

pub fn hhmm(m: u32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

pub fn parse_hhmm(input: &str) -> Result<u32, String> {
    let (h, m) = input.split_once(':').ok_or(())
        .and_then(|(h, m)| Ok((h.parse::<u32>().map_err(|_| ())?, m.parse::<u32>().map_err(|_| ())?)))
        .map_err(|_| format!("Invalid time: '{input}'. Expected 'HH:MM'."))?;
    Ok(h * 60 + m)
}

pub fn day_label(d: NaiveDate) -> String {
    d.format("%a %d %b").to_string()
}

/// Sun-Thu.
pub fn workdays(from: NaiveDate, count: usize) -> Vec<NaiveDate> {
    let mut out = vec![];
    let mut d = from;
    while out.len() < count {
        if !matches!(d.weekday(), Weekday::Fri | Weekday::Sat) {
            out.push(d);
        }
        d += Duration::days(1);
    }
    out
}

// availabilityView digits: 0 free, 1 tentative, 2 busy, 3 oof, 4 working elsewhere.
// Tier 0 is bookable, 1 is negotiable, 2 is off the table. A missing digit
// (schedule error, external mailbox) reads as negotiable.
pub fn tier_of(c: Option<char>) -> u8 {
    match c {
        Some('0' | '4') => 0,
        Some('2' | '3') => 2,
        _ => 1,
    }
}

#[derive(Clone, Debug)]
pub struct Slot {
    pub day: NaiveDate,
    pub start: u32, // minutes from midnight, local
    pub end: u32,
    pub tier: u8,
    pub holds: Vec<String>, // who is tentative/unknown in this slot
    pub adjacent: u8,       // 0-2: how many sides touch one of your meetings
}

pub type Views = [(String, String)];

/// Every start on the SLOT grid where the meeting fits and nobody is busy. `views`
/// holds one availabilityView per person, all covering the same window starting at
/// `win_start`; `me` names the organizer's view for adjacency.
pub fn find_slots(day: NaiveDate, win_start: u32, slot_count: usize, views: &Views, me: &str, length: usize, not_before: u32) -> Vec<Slot> {
    let mine: Vec<char> = views.iter().find(|(w, _)| w == me).map(|(_, v)| v.chars().collect()).unwrap_or_default();
    let in_meeting = |j: isize| j >= 0 && (j as usize) < slot_count && matches!(mine.get(j as usize), Some('1' | '2' | '3'));
    let mut out = vec![];
    for i in 0..=slot_count.saturating_sub(length) {
        if i + length > slot_count {
            break;
        }
        let start = win_start + i as u32 * SLOT;
        if start < not_before {
            continue;
        }
        let (mut tier, mut holds) = (0, vec![]);
        for (who, view) in views {
            let v: Vec<char> = view.chars().collect();
            for j in i..i + length {
                let t = tier_of(v.get(j).copied());
                if t > 0 && !holds.contains(who) {
                    holds.push(who.clone());
                }
                tier = tier.max(t);
            }
        }
        if tier >= 2 {
            continue;
        }
        out.push(Slot { day, start, end: start + length as u32 * SLOT, tier, holds, adjacent: in_meeting(i as isize - 1) as u8 + in_meeting((i + length) as isize) as u8 });
    }
    out
}

/// Clean before tentative, then slots that fill a gap between your meetings,
/// then ones that sit next to one, then earliest.
pub fn rank_slots(mut s: Vec<Slot>) -> Vec<Slot> {
    s.sort_by(|a, b| a.tier.cmp(&b.tier).then(b.adjacent.cmp(&a.adjacent)).then(a.day.cmp(&b.day)).then(a.start.cmp(&b.start)));
    s
}

/// Union of overlapping candidate slots into maximal free windows.
pub fn merge_windows(slots: &[Slot]) -> Vec<(u32, u32)> {
    let mut sorted: Vec<&Slot> = slots.iter().collect();
    sorted.sort_by_key(|s| s.start);
    let mut out: Vec<(u32, u32)> = vec![];
    for s in sorted {
        match out.last_mut() {
            Some(last) if s.start <= last.1 => last.1 = last.1.max(s.end),
            _ => out.push((s.start, s.end)),
        }
    }
    out
}

pub fn describe(s: &Slot) -> String {
    let w = ["open block", "next to a meeting", "between meetings"][s.adjacent as usize];
    if s.tier > 0 { format!("{w}; tentative/unknown: {}", s.holds.join(", ")) } else { w.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots() {
        // 09:00-12:00, 6 slots. You: meeting 10:00-10:30. Them: tentative 11:00-11:30.
        let views = vec![("you".to_string(), "002000".to_string()), ("them".to_string(), "000010".to_string())];
        let day = NaiveDate::from_ymd_opt(2026, 10, 11).unwrap();
        let s = find_slots(day, 540, 6, &views, "you", 2, 0);
        let at = |m: u32| s.iter().find(|x| x.start == m);
        assert!(at(540).is_some_and(|x| x.tier == 0 && x.adjacent == 1), "09:00 clean, next to meeting");
        assert!(at(570).is_none() && at(600).is_none(), "slots overlapping your meeting are dropped");
        assert!(at(630).is_some_and(|x| x.tier == 1 && x.holds[0] == "them"), "10:30 tentative on them");
        assert_eq!(rank_slots(s.clone())[0].start, 540);
        assert_eq!(find_slots(day, 540, 6, &[("you".into(), String::new())], "you", 1, 0)[0].tier, 1, "missing view = tentative");
        let wd = workdays(NaiveDate::from_ymd_opt(2026, 10, 15).unwrap(), 2);
        assert_eq!(wd[1], NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(), "workdays skip Fri/Sat");
        assert_eq!(parse_duration("1:30"), Ok(90));
    }
}
