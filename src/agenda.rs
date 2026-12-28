//! Turning events into a dated agenda: duplicate removal by UID, recurrence
//! expansion (RRULE, RDATE, EXDATE, RECURRENCE-ID overrides) and removal
//! of identical occurrences that come from different calendars.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDateTime};
use jiff::tz::TimeZone;
use rrule::{RRule, RRuleSet, Unvalidated};

use crate::event::{Event, Time, midnight};
use crate::zone::{from_utc, to_utc};

/// One entry in the agenda, in the display time zone.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    pub all_day: bool,
    pub start: NaiveDateTime,
    /// Exclusive end. For all-day entries this is midnight after the last day.
    pub end: NaiveDateTime,
    pub summary: String,
    pub location: String,
    /// Calendar names, joined with ", " when the same entry came from several.
    pub calendar: String,
    pub uid: Option<String>,
    /// From an event or instance with `STATUS:CANCELLED`.
    pub cancelled: bool,
}

/// Wall-clock range `[from, to)` in the display zone.
#[derive(Debug, Clone, Copy)]
pub struct Range {
    pub from: NaiveDateTime,
    pub to: NaiveDateTime,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub events: usize,
    pub uid_duplicates: usize,
    pub content_duplicates: usize,
    /// Cancelled entries inside the range.
    pub cancelled: usize,
    pub warnings: Vec<String>,
}

/// Most occurrences one event may produce inside the range.
const MAX_PER_EVENT: u16 = u16::MAX;

/// Build the agenda for `range`, shown in `display`. Cancelled entries are
/// counted and left out unless `include_cancelled` is set.
pub fn agenda(
    events: Vec<Event>,
    range: Range,
    display: &TimeZone,
    keep_duplicates: bool,
    include_cancelled: bool,
) -> (Vec<Occurrence>, Report) {
    let mut report = Report {
        events: events.len(),
        ..Default::default()
    };
    let events = dedupe_by_uid(events, &mut report);

    // Instances replaced or cancelled by a RECURRENCE-ID override, per UID.
    let mut overridden: HashMap<&str, Vec<NaiveDateTime>> = HashMap::new();
    for e in &events {
        if let (Some(uid), Some(rid)) = (&e.uid, &e.recurrence_id) {
            overridden
                .entry(uid.as_str())
                .or_default()
                .push(instant(rid));
        }
    }

    let mut out = Vec::new();
    for e in &events {
        let skip: &[NaiveDateTime] = match (&e.uid, &e.recurrence_id) {
            (Some(uid), None) => overridden
                .get(uid.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            _ => &[],
        };
        out.extend(expand(e, skip, range, display, &mut report.warnings));
    }
    out.sort_by(|a, b| {
        (a.start.date(), !a.all_day, a.start, &a.summary, a.cancelled).cmp(&(
            b.start.date(),
            !b.all_day,
            b.start,
            &b.summary,
            b.cancelled,
        ))
    });
    if !keep_duplicates {
        out = dedupe_by_content(out, &mut report);
    }
    report.cancelled = out.iter().filter(|o| o.cancelled).count();
    if !include_cancelled {
        out.retain(|o| !o.cancelled);
    }
    (out, report)
}

/// Keep one event per (UID, RECURRENCE-ID): highest SEQUENCE, then the most
/// recent LAST-MODIFIED/DTSTAMP, then the first one read.
fn dedupe_by_uid(events: Vec<Event>, report: &mut Report) -> Vec<Event> {
    let mut index: HashMap<(String, Option<String>), usize> = HashMap::new();
    let mut kept: Vec<Event> = Vec::new();
    for e in events {
        let Some(uid) = e.uid.clone() else {
            kept.push(e);
            continue;
        };
        let key = (uid, e.recurrence_id.as_ref().map(instant_key));
        match index.get(&key) {
            Some(&i) => {
                report.uid_duplicates += 1;
                if (e.sequence, &e.modified) > (kept[i].sequence, &kept[i].modified) {
                    kept[i] = e;
                }
            }
            None => {
                index.insert(key, kept.len());
                kept.push(e);
            }
        }
    }
    kept
}

/// Drop entries with the same title, start and end as an earlier one; the
/// kept entry lists every calendar it came from.
fn dedupe_by_content(list: Vec<Occurrence>, report: &mut Report) -> Vec<Occurrence> {
    let mut index: HashMap<(String, NaiveDateTime, NaiveDateTime, bool, bool), usize> =
        HashMap::new();
    let mut kept: Vec<Occurrence> = Vec::new();
    for o in list {
        let key = (
            normalize(&o.summary),
            o.start,
            o.end,
            o.all_day,
            o.cancelled,
        );
        match index.get(&key) {
            Some(&i) => {
                report.content_duplicates += 1;
                let k = &mut kept[i];
                if !k.calendar.split(", ").any(|c| c == o.calendar) {
                    k.calendar = format!("{}, {}", k.calendar, o.calendar);
                }
            }
            None => {
                index.insert(key, kept.len());
                kept.push(o);
            }
        }
    }
    kept
}

/// Lower case with runs of whitespace collapsed, for comparing titles.
pub fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A key that is equal for two values naming the same instant (or the same
/// date / floating time).
pub fn instant_key(t: &Time) -> String {
    match t {
        Time::Date(d) => d.to_string(),
        Time::Floating(n) => format!("floating {n}"),
        _ => instant(t).to_string(),
    }
}

/// The UTC time of a value. Dates and floating times have no zone and are
/// carried as written.
fn instant(t: &Time) -> NaiveDateTime {
    match t {
        Time::Date(d) => midnight(*d),
        Time::Floating(n) | Time::Utc(n) => *n,
        Time::Zoned(n, z) => to_utc(z, *n),
    }
}

/// The wall-clock time of an instant in the zone `start` is written in, which
/// is where its recurrence rules apply.
fn wall_clock(start: &Time, at: NaiveDateTime) -> NaiveDateTime {
    match start {
        Time::Zoned(_, z) => from_utc(z, at),
        _ => at,
    }
}

/// The rrule crate runs on wall-clock times labelled as UTC, so that the zone
/// rules in use are always those of [`crate::zone`].
fn for_rrule(n: NaiveDateTime) -> DateTime<rrule::Tz> {
    n.and_utc().with_timezone(&rrule::Tz::UTC)
}

/// Wall-clock time of an occurrence in the display zone.
fn shown(kind: &Time, at: NaiveDateTime, display: &TimeZone) -> NaiveDateTime {
    match kind {
        Time::Date(_) | Time::Floating(_) => at,
        Time::Utc(_) | Time::Zoned(..) => from_utc(display, at),
    }
}

fn length(e: &Event) -> Duration {
    let d = match (&e.end, e.duration) {
        (Some(end), _) => instant(end) - instant(&e.start),
        (None, Some(d)) => d,
        (None, None) if e.start.is_date() => Duration::days(1),
        (None, None) => Duration::zero(),
    };
    if e.start.is_date() && d <= Duration::zero() {
        Duration::days(1)
    } else {
        d.max(Duration::zero())
    }
}

/// Rewrite UNTIL to the wall clock the rule runs on. RFC 5545 wants UNTIL in
/// UTC when DTSTART has a time zone, but many calendars write a plain date
/// (`UNTIL=20261231`, read as the end of that day) or a local time.
fn until_on_wall_clock(rule: &str, start: &Time) -> String {
    let parts: Vec<String> = rule
        .split(';')
        .map(|part| {
            let Some((key, value)) = part.split_once('=') else {
                return part.to_string();
            };
            if !key.trim().eq_ignore_ascii_case("UNTIL") {
                return part.to_string();
            }
            let local = match crate::event::parse_time(value, None, None) {
                Ok((Time::Date(d), _)) => d.and_hms_opt(23, 59, 59).expect("valid time"),
                Ok((Time::Floating(n), _)) => n,
                Ok((Time::Utc(n), _)) => wall_clock(start, n),
                _ => return part.to_string(),
            };
            format!("{key}={}", local.format("%Y%m%dT%H%M%SZ"))
        })
        .collect();
    parts.join(";")
}

/// All occurrences of one event that overlap `range`.
fn expand(
    e: &Event,
    skip: &[NaiveDateTime],
    range: Range,
    display: &TimeZone,
    warnings: &mut Vec<String>,
) -> Vec<Occurrence> {
    let start = instant(&e.start);
    let len = length(e);
    let label = || match &e.uid {
        Some(uid) => format!("{}: event {:?} (UID {uid})", e.source, e.summary),
        None => format!("{}: event {:?}", e.source, e.summary),
    };

    let starts: Vec<NaiveDateTime> =
        if e.recurrence_id.is_some() || (e.rrules.is_empty() && e.rdates.is_empty()) {
            vec![start]
        } else {
            let start = for_rrule(wall_clock(&e.start, start));
            let mut set = RRuleSet::new(start);
            let mut any_rule = false;
            let mut start_missing = false;
            for r in &e.rrules {
                let parsed = until_on_wall_clock(r, &e.start).parse::<RRule<Unvalidated>>();
                match parsed.and_then(|u| Ok((u.clone(), u.validate(start)?))) {
                    Ok((u, v)) => {
                        any_rule = true;
                        // RFC 5545 3.8.5.3: DTSTART is the first instance and
                        // counts toward COUNT, even when the rule would not
                        // produce it (the RFC calls that set undefined; this
                        // follows the text of 3.8.5.3 and 3.3.10).
                        let first = RRuleSet::new(start).rrule(v.clone()).all(1).dates;
                        if first.first() == Some(&start) {
                            set = set.rrule(v);
                            continue;
                        }
                        start_missing = true;
                        warnings.push(format!(
                            "{}: DTSTART does not match RRULE {r:?}; shown as the first instance",
                            label()
                        ));
                        match u.get_count() {
                            Some(n) if n <= 1 => {}
                            Some(n) => match u.count(n - 1).validate(start) {
                                Ok(v) => set = set.rrule(v),
                                Err(err) => warnings
                                    .push(format!("{}: RRULE {r:?} ignored: {err}", label())),
                            },
                            None => set = set.rrule(v),
                        }
                    }
                    Err(err) => warnings.push(format!("{}: RRULE {r:?} ignored: {err}", label())),
                }
            }
            if !any_rule || start_missing {
                set = set.rdate(start);
            }
            for d in &e.rdates {
                set = set.rdate(for_rrule(wall_clock(&e.start, instant(d))));
            }
            // Wide window on purpose: the exact overlap test happens below.
            let lo = for_rrule(range.from - len - Duration::days(2));
            let hi = for_rrule(range.to + Duration::days(2));
            let result = set.after(lo).before(hi).all(MAX_PER_EVENT);
            if result.limited && result.dates.len() == usize::from(MAX_PER_EVENT) {
                warnings.push(format!(
                    "{}: more than {MAX_PER_EVENT} occurrences in range, rest skipped",
                    label()
                ));
            }
            let excluded: Vec<NaiveDateTime> = e.exdates.iter().map(instant).collect();
            let mut dates: Vec<NaiveDateTime> = result
                .dates
                .iter()
                .map(|d| match &e.start {
                    Time::Zoned(_, z) => to_utc(z, d.naive_utc()),
                    _ => d.naive_utc(),
                })
                .filter(|d| !excluded.contains(d))
                .collect();
            // RFC 5545 3.8.5.3: duplicate instances are ignored (an RDATE on a rule
            // date, or two wall-clock times that are one instant around a gap).
            dates.sort_unstable();
            dates.dedup();
            dates
        };

    starts
        .into_iter()
        .filter(|s| !skip.contains(s))
        .filter_map(|s| {
            let (begin, end) = (
                shown(&e.start, s, display),
                shown(&e.start, s + len, display),
            );
            let overlaps = if begin == end {
                begin >= range.from && begin < range.to
            } else {
                begin < range.to && end > range.from
            };
            overlaps.then(|| Occurrence {
                all_day: e.start.is_date(),
                start: begin,
                end,
                summary: e.summary.clone(),
                location: e.location.clone(),
                calendar: e.calendar.clone(),
                uid: e.uid.clone(),
                cancelled: e.cancelled,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::event_from;
    use crate::parse::parse;

    fn events(ics: &str, calendar: &str) -> Vec<Event> {
        let text = format!("BEGIN:VCALENDAR\n{ics}\nEND:VCALENDAR\n");
        let (top, w) = parse(&text, calendar);
        assert!(w.is_empty(), "{w:?}");
        top[0]
            .children
            .iter()
            .map(|c| event_from(c, "test.ics", calendar).unwrap().0)
            .collect()
    }

    fn zone(id: &str) -> TimeZone {
        crate::zone::lookup_zone(id).unwrap()
    }

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    fn range(a: &str, b: &str) -> Range {
        Range {
            from: dt(a),
            to: dt(b),
        }
    }

    fn starts(list: &[Occurrence]) -> Vec<String> {
        list.iter()
            .map(|o| o.start.format("%Y-%m-%d %H:%M").to_string())
            .collect()
    }

    #[test]
    fn weekly_rule_keeps_wall_clock_across_dst() {
        let ev = events(
            "BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\nDTSTART;TZID=America/Toronto:20261026T090000\nDTEND;TZID=America/Toronto:20261026T091500\nRRULE:FREQ=WEEKLY;COUNT=3\nEND:VEVENT",
            "work",
        );
        let (list, report) = agenda(
            ev,
            range("2026-10-01 00:00", "2026-12-01 00:00"),
            &zone("America/Toronto"),
            false,
            false,
        );
        assert_eq!(
            starts(&list),
            ["2026-10-26 09:00", "2026-11-02 09:00", "2026-11-09 09:00"]
        );
        assert_eq!(list[0].end, dt("2026-10-26 09:15"));
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn converts_to_display_zone() {
        let ev = events(
            "BEGIN:VEVENT\nUID:c\nSUMMARY:Call\nDTSTART;TZID=Europe/Berlin:20261124T170000\nDURATION:PT30M\nEND:VEVENT",
            "work",
        );
        let (list, _) = agenda(
            ev,
            range("2026-11-24 00:00", "2026-11-25 00:00"),
            &zone("America/Toronto"),
            false,
            false,
        );
        assert_eq!(starts(&list), ["2026-11-24 11:00"]);
        assert_eq!(list[0].end, dt("2026-11-24 11:30"));
    }

    #[test]
    fn exdate_and_override_replace_instances() {
        let ev = events(
            "BEGIN:VEVENT\nUID:r\nSUMMARY:Review\nDTSTART:20261123T150000Z\nDTEND:20261123T160000Z\nRRULE:FREQ=DAILY;COUNT=4\nEXDATE:20261124T150000Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:r\nRECURRENCE-ID:20261125T150000Z\nSUMMARY:Review (moved)\nDTSTART:20261125T180000Z\nDTEND:20261125T190000Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:r\nRECURRENCE-ID:20261126T150000Z\nSTATUS:CANCELLED\nSUMMARY:Review\nDTSTART:20261126T150000Z\nEND:VEVENT",
            "work",
        );
        let (list, report) = agenda(
            ev,
            range("2026-11-20 00:00", "2026-11-30 00:00"),
            &TimeZone::UTC,
            false,
            false,
        );
        assert_eq!(starts(&list), ["2026-11-23 15:00", "2026-11-25 18:00"]);
        assert_eq!(list[1].summary, "Review (moved)");
        assert_eq!(report.cancelled, 1);
    }

    #[test]
    fn cancelled_entries_counted_in_range_and_shown_on_request() {
        // A cancelled series, a cancelled instance of an active series, and an
        // active event with the same title and time as a cancelled one.
        let ev = events(
            "BEGIN:VEVENT\nUID:c\nSTATUS:CANCELLED\nSUMMARY:Old sync\nDTSTART:20261123T090000Z\nRRULE:FREQ=DAILY;COUNT=10\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:r\nSUMMARY:Review\nDTSTART:20261123T150000Z\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:r\nRECURRENCE-ID:20261124T150000Z\nSTATUS:CANCELLED\nSUMMARY:Review\nDTSTART:20261124T150000Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:x\nSTATUS:CANCELLED\nSUMMARY:Lunch\nDTSTART:20261125T120000Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:y\nSUMMARY:Lunch\nDTSTART:20261125T120000Z\nEND:VEVENT",
            "work",
        );
        let r = range("2026-11-24 00:00", "2026-11-26 00:00");
        let (list, report) = agenda(ev.clone(), r, &TimeZone::UTC, false, false);
        assert_eq!(starts(&list), ["2026-11-25 12:00", "2026-11-25 15:00"]);
        assert!(list.iter().all(|o| !o.cancelled));
        // Old sync on the 24th and 25th, Review on the 24th, Lunch: 4 in range.
        assert_eq!(report.cancelled, 4);
        assert_eq!(report.content_duplicates, 0);

        let (list, report) = agenda(ev, r, &TimeZone::UTC, false, true);
        assert_eq!(report.cancelled, 4);
        let shown: Vec<_> = list
            .iter()
            .map(|o| (o.start.to_string(), o.summary.as_str(), o.cancelled))
            .collect();
        assert_eq!(
            shown,
            [
                ("2026-11-24 09:00:00".into(), "Old sync", true),
                ("2026-11-24 15:00:00".into(), "Review", true),
                ("2026-11-25 09:00:00".into(), "Old sync", true),
                ("2026-11-25 12:00:00".into(), "Lunch", false),
                ("2026-11-25 12:00:00".into(), "Lunch", true),
                ("2026-11-25 15:00:00".into(), "Review", false),
            ]
        );
    }

    #[test]
    fn all_day_events_stay_on_their_date() {
        let ev = events(
            "BEGIN:VEVENT\nUID:h\nSUMMARY:Inventory day\nDTSTART;VALUE=DATE:20261127\nRRULE:FREQ=MONTHLY;BYMONTHDAY=27;COUNT=2\nEND:VEVENT",
            "store",
        );
        let (list, _) = agenda(
            ev,
            range("2026-11-01 00:00", "2027-01-01 00:00"),
            &zone("Pacific/Auckland"),
            false,
            false,
        );
        assert_eq!(starts(&list), ["2026-11-27 00:00", "2026-12-27 00:00"]);
        assert!(list[0].all_day);
        assert_eq!(list[0].end, dt("2026-11-28 00:00"));
    }

    #[test]
    fn keeps_highest_sequence_for_same_uid() {
        let mut ev = events(
            "BEGIN:VEVENT\nUID:s\nSEQUENCE:1\nSUMMARY:Old\nDTSTART:20261123T100000Z\nEND:VEVENT",
            "a",
        );
        ev.extend(events(
            "BEGIN:VEVENT\nUID:s\nSEQUENCE:2\nSUMMARY:New\nDTSTART:20261123T110000Z\nEND:VEVENT",
            "b",
        ));
        let (list, report) = agenda(
            ev,
            range("2026-11-23 00:00", "2026-11-24 00:00"),
            &TimeZone::UTC,
            false,
            false,
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].summary, "New");
        assert_eq!(report.uid_duplicates, 1);
    }

    #[test]
    fn merges_same_entry_from_two_calendars() {
        let mut ev = events(
            "BEGIN:VEVENT\nUID:1\nSUMMARY:Dentist\nDTSTART:20261123T100000Z\nDTEND:20261123T110000Z\nEND:VEVENT",
            "home",
        );
        ev.extend(events("BEGIN:VEVENT\nUID:2\nSUMMARY:dentist \nDTSTART:20261123T100000Z\nDTEND:20261123T110000Z\nEND:VEVENT", "work"));
        let (list, report) = agenda(
            ev.clone(),
            range("2026-11-23 00:00", "2026-11-24 00:00"),
            &TimeZone::UTC,
            false,
            false,
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].calendar, "home, work");
        assert_eq!(report.content_duplicates, 1);
        let (list, _) = agenda(
            ev,
            range("2026-11-23 00:00", "2026-11-24 00:00"),
            &TimeZone::UTC,
            true,
            false,
        );
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn bad_rule_is_reported_and_start_kept() {
        let ev = events(
            "BEGIN:VEVENT\nUID:b\nSUMMARY:X\nDTSTART:20261123T100000Z\nRRULE:FREQ=SOMETIMES\nEND:VEVENT",
            "a",
        );
        let (list, report) = agenda(
            ev,
            range("2026-11-23 00:00", "2026-11-24 00:00"),
            &TimeZone::UTC,
            false,
            false,
        );
        assert_eq!(list.len(), 1);
        assert!(
            report.warnings[0].contains("FREQ=SOMETIMES"),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn date_until_is_read_as_end_of_that_day() {
        let ev = events(
            "BEGIN:VEVENT\nUID:g\nSUMMARY:Gym\nDTSTART;TZID=America/Vancouver:20261201T063000\nRRULE:FREQ=DAILY;UNTIL=20261203\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:p\nSUMMARY:Payday\nDTSTART;VALUE=DATE:20261201\nRRULE:FREQ=DAILY;UNTIL=20261202\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:l\nSUMMARY:Lunch\nDTSTART;TZID=America/Vancouver:20261201T120000\nRRULE:FREQ=DAILY;UNTIL=20261202T120000\nEND:VEVENT",
            "home",
        );
        let (list, report) = agenda(
            ev,
            range("2026-12-01 00:00", "2026-12-10 00:00"),
            &zone("America/Vancouver"),
            false,
            false,
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let summaries: Vec<&str> = list.iter().map(|o| o.summary.as_str()).collect();
        assert_eq!(
            summaries,
            ["Payday", "Gym", "Lunch", "Payday", "Gym", "Lunch", "Gym"]
        );
    }

    fn run(ics: &str, from: &str, to: &str) -> (Vec<String>, Vec<String>) {
        let (list, report) = agenda(
            events(ics, "a"),
            range(from, to),
            &TimeZone::UTC,
            false,
            false,
        );
        (starts(&list), report.warnings)
    }

    #[test]
    fn unsynced_dtstart_is_first_instance_and_counts() {
        // 2026-11-24 is a Tuesday; the rule only gives Mondays.
        let ev = |rule: &str, extra: &str| {
            format!(
                "BEGIN:VEVENT\nUID:t\nSUMMARY:X\nDTSTART:20261124T100000Z\nRRULE:{rule}\n{extra}END:VEVENT"
            )
        };
        let (from, to) = ("2026-11-01 00:00", "2027-01-01 00:00");

        let (s, w) = run(&ev("FREQ=WEEKLY;BYDAY=MO;COUNT=2", ""), from, to);
        assert_eq!(s, ["2026-11-24 10:00", "2026-11-30 10:00"]);
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("DTSTART does not match"), "{w:?}");

        let (s, _) = run(&ev("FREQ=WEEKLY;BYDAY=MO;COUNT=1", ""), from, to);
        assert_eq!(s, ["2026-11-24 10:00"]);

        let (s, _) = run(
            &ev("FREQ=WEEKLY;BYDAY=MO;UNTIL=20261208T000000Z", ""),
            from,
            to,
        );
        assert_eq!(
            s,
            ["2026-11-24 10:00", "2026-11-30 10:00", "2026-12-07 10:00"]
        );

        // EXDATE still removes it.
        let (s, _) = run(
            &ev("FREQ=WEEKLY;BYDAY=MO;COUNT=2", "EXDATE:20261124T100000Z\n"),
            from,
            to,
        );
        assert_eq!(s, ["2026-11-30 10:00"]);

        // A rule that matches DTSTART gives no warning and no extra instance.
        let (s, w) = run(&ev("FREQ=WEEKLY;BYDAY=TU;COUNT=2", ""), from, to);
        assert_eq!(s, ["2026-11-24 10:00", "2026-12-01 10:00"]);
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn rules_run_on_the_wall_clock_around_a_gap() {
        // 02:30 does not exist in Toronto on 2027-03-14; RFC 5545 reads it as
        // 03:30. UNTIL and EXDATE in UTC, as most calendars write them.
        let ev = events(
            "BEGIN:VEVENT\nUID:n\nSUMMARY:Backup\nDTSTART;TZID=America/Toronto:20270312T023000\nDURATION:PT15M\nRRULE:FREQ=DAILY;UNTIL=20270316T063000Z\nEXDATE:20270315T063000Z\nEND:VEVENT",
            "work",
        );
        let (list, report) = agenda(
            ev,
            range("2027-03-01 00:00", "2027-04-01 00:00"),
            &zone("America/Toronto"),
            false,
            false,
        );
        assert_eq!(
            starts(&list),
            [
                "2027-03-12 02:30",
                "2027-03-13 02:30",
                "2027-03-14 03:30",
                "2027-03-16 02:30"
            ]
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }
}
