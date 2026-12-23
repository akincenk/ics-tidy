//! Time zone lookup and conversion between wall-clock time and UTC.
//!
//! The rules come from the operating system's copy of the IANA database when
//! there is one, so they stay current without a new release of this crate, and
//! otherwise from the copy built into the binary.

use chrono::{DateTime, Datelike, NaiveDateTime, TimeDelta, Timelike};
use jiff::Timestamp;
use jiff::civil;
use jiff::tz::{AmbiguousOffset, Offset, TimeZone};

use crate::windows_zones::WINDOWS_ZONES;

/// Find a zone by its IANA name or by the Windows name that Outlook and
/// Exchange write (`Pacific Standard Time`). Some producers write a leading
/// slash (`/Europe/Berlin`), which is accepted.
pub fn lookup_zone(id: &str) -> Option<TimeZone> {
    let id = id.trim().trim_start_matches('/');
    let iana = WINDOWS_ZONES
        .iter()
        .find(|(windows, _)| windows.eq_ignore_ascii_case(id))
        .map_or(id, |(_, iana)| iana);
    TimeZone::get(iana)
        .ok()
        // "Etc/Unknown" is a valid name for "no idea", which behaves like UTC.
        .filter(|tz| !tz.is_unknown())
}

/// Local time to UTC per RFC 5545 3.3.5: a repeated time means the first
/// one; a time inside a gap uses the UTC offset from before the gap.
pub fn to_utc(tz: &TimeZone, local: NaiveDateTime) -> NaiveDateTime {
    let offset = match tz.to_ambiguous_timestamp(civil_from(local)).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        AmbiguousOffset::Gap { before, .. } | AmbiguousOffset::Fold { before, .. } => before,
    };
    local - delta(offset)
}

/// UTC to the wall-clock time in `tz`.
pub fn from_utc(tz: &TimeZone, utc: NaiveDateTime) -> NaiveDateTime {
    let seconds = utc.and_utc().timestamp();
    // Outside jiff's years (-9999 to 9999) the nearest known offset is used.
    let at = Timestamp::from_second(seconds).unwrap_or(if seconds < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    });
    utc + delta(tz.to_offset(at))
}

fn delta(offset: Offset) -> TimeDelta {
    TimeDelta::seconds(offset.seconds().into())
}

fn civil_from(n: NaiveDateTime) -> civil::DateTime {
    let nearest = if n < DateTime::UNIX_EPOCH.naive_utc() {
        civil::DateTime::MIN
    } else {
        civil::DateTime::MAX
    };
    let Ok(year) = i16::try_from(n.year()) else {
        return nearest;
    };
    civil::DateTime::new(
        year,
        n.month() as i8,
        n.day() as i8,
        n.hour() as i8,
        n.minute() as i8,
        n.second() as i8,
        0,
    )
    .unwrap_or(nearest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZoneDatabase;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn built_in_rules_know_the_2026_change_in_british_columbia() {
        // Permanent UTC-7 (tz database 2026b); older data says UTC-8 in winter.
        // Uses the built-in copy, as the system's may be old where tests run.
        let tz = TimeZoneDatabase::bundled()
            .get("America/Vancouver")
            .unwrap();
        assert_eq!(
            from_utc(&tz, dt("2026-12-23 20:00")),
            dt("2026-12-23 13:00")
        );
        assert_eq!(to_utc(&tz, dt("2026-12-23 13:00")), dt("2026-12-23 20:00"));
        assert_eq!(
            from_utc(&tz, dt("2025-12-23 20:00")),
            dt("2025-12-23 12:00")
        );
    }

    #[test]
    fn gaps_and_repeated_times_follow_the_rfc() {
        // Toronto springs forward 2027-03-14 02:00 EST to 03:00 EDT.
        let tz = lookup_zone("America/Toronto").unwrap();
        assert_eq!(to_utc(&tz, dt("2027-03-14 02:30")), dt("2027-03-14 07:30"));
        // and falls back 2026-11-01 02:00 EDT to 01:00 EST: the first 01:30.
        assert_eq!(to_utc(&tz, dt("2026-11-01 01:30")), dt("2026-11-01 05:30"));
    }

    #[test]
    fn dates_past_the_last_known_year_do_not_panic() {
        let tz = lookup_zone("America/Toronto").unwrap();
        for s in ["0000-01-01 00:00", "9999-12-31 23:59"] {
            assert_eq!(from_utc(&tz, to_utc(&tz, dt(s))), dt(s));
        }
        let far = dt("9999-12-31 00:00") + TimeDelta::days(4000 * 365);
        assert_eq!(from_utc(&tz, to_utc(&tz, far)), far);
    }

    #[test]
    fn windows_names_stand_for_iana_zones() {
        for (windows, iana) in [
            ("Pacific Standard Time", "America/Los_Angeles"),
            ("W. Europe Standard Time", "Europe/Berlin"),
            ("turkey standard time", "Europe/Istanbul"),
            ("UTC", "Etc/UTC"),
        ] {
            assert_eq!(lookup_zone(windows), lookup_zone(iana), "{windows}");
            assert!(lookup_zone(windows).is_some(), "{windows}");
        }
        // Every row must name a zone that exists, or its events lose their zone.
        let db = TimeZoneDatabase::bundled();
        for (windows, iana) in WINDOWS_ZONES {
            assert!(db.get(iana).is_ok(), "{windows}: {iana}");
        }
    }

    #[test]
    fn names_that_are_not_zones() {
        for id in ["", "/", "Mars/Base", "Etc/Unknown", "../../../etc/passwd"] {
            assert!(lookup_zone(id).is_none(), "{id:?}");
        }
        assert!(lookup_zone(" /Europe/Berlin").is_some());
    }
}
