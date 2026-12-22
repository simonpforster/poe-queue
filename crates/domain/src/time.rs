//! The one place that names a date-time library.
//!
//! Timestamps are stored as TEXT and compared as strings in SQL, so the
//! written shape is a contract: `YYYY-MM-DDTHH:MM:SS[.fraction]+00:00`, the
//! fraction having 0, 3, 6 or 9 digits (the shortest that is exact).
//! A `Z` suffix would sort differently from `+00:00`.

use std::fmt::Write as _;

use thiserror::Error;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

pub type Timestamp = OffsetDateTime;
pub type Duration = time::Duration;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct ParseTimestampError(String);

#[must_use]
pub fn now() -> Timestamp {
    OffsetDateTime::now_utc()
}

#[must_use]
pub fn to_db_string(ts: Timestamp) -> String {
    let ts = ts.to_offset(UtcOffset::UTC);
    let mut out = date_and_time(ts, 'T', true);
    let nanos = ts.nanosecond();
    let _ = match nanos {
        0 => Ok(()),
        n if n % 1_000_000 == 0 => write!(out, ".{:03}", n / 1_000_000),
        n if n % 1_000 == 0 => write!(out, ".{:06}", n / 1_000),
        n => write!(out, ".{n:09}"),
    };
    out.push_str("+00:00");
    out
}

/// Whole seconds since the Unix epoch, for compact storage.
#[must_use]
pub fn to_unix_seconds(ts: Timestamp) -> i64 {
    ts.unix_timestamp()
}

/// # Errors
///
/// Returns [`ParseTimestampError`] when `secs` is out of range.
pub fn from_unix_seconds(secs: i64) -> Result<Timestamp, ParseTimestampError> {
    OffsetDateTime::from_unix_timestamp(secs).map_err(|e| ParseTimestampError(e.to_string()))
}

/// The audit log's human-readable form, in UTC.
#[must_use]
pub fn to_display_string(ts: Timestamp) -> String {
    let mut out = date_and_time(ts.to_offset(UtcOffset::UTC), ' ', false);
    out.push_str(" UTC");
    out
}

/// Formatted by hand: writing to a `String` can't fail, so there is no error to handle.
fn date_and_time(ts: Timestamp, separator: char, with_seconds: bool) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{:04}-{:02}-{:02}{separator}{:02}:{:02}",
        ts.year(),
        u8::from(ts.month()),
        ts.day(),
        ts.hour(),
        ts.minute(),
    );
    if with_seconds {
        let _ = write!(out, ":{:02}", ts.second());
    }
    out
}

/// Accepts RFC 3339 with any offset, and SQLite's `datetime('now')` default
/// (`YYYY-MM-DD HH:MM:SS`, UTC).
///
/// # Errors
///
/// Returns [`ParseTimestampError`] when `s` matches neither form.
pub fn parse_db_string(s: &str) -> Result<Timestamp, ParseTimestampError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map(|d| d.to_offset(UtcOffset::UTC))
        .or_else(|_| {
            PrimitiveDateTime::parse(
                s,
                format_description!("[year]-[month]-[day] [hour]:[minute]:[second]"),
            )
            .map(PrimitiveDateTime::assume_utc)
        })
        .map_err(|e| ParseTimestampError(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64, nanos: u32) -> Timestamp {
        OffsetDateTime::from_unix_timestamp(secs)
            .unwrap()
            .replace_nanosecond(nanos)
            .unwrap()
    }

    // 2026-01-02T03:04:05Z
    const T: i64 = 1_767_323_045;

    #[test]
    fn writes_a_plus_zero_offset_and_the_shortest_exact_fraction() {
        for (nanos, want) in [
            (0, "2026-01-02T03:04:05+00:00"),
            (120_000_000, "2026-01-02T03:04:05.120+00:00"),
            (123_000_000, "2026-01-02T03:04:05.123+00:00"),
            (123_400_000, "2026-01-02T03:04:05.123400+00:00"),
            (123_456_000, "2026-01-02T03:04:05.123456+00:00"),
            (123_456_700, "2026-01-02T03:04:05.123456700+00:00"),
            (123_456_789, "2026-01-02T03:04:05.123456789+00:00"),
            (1, "2026-01-02T03:04:05.000000001+00:00"),
        ] {
            assert_eq!(to_db_string(at(T, nanos)), want);
        }
    }

    #[test]
    fn written_strings_sort_like_the_instants() {
        let instants = [
            at(T, 0),
            at(T, 1),
            at(T, 500_000_000),
            at(T, 999_999_999),
            at(T + 1, 0),
        ];
        let mut strings: Vec<String> = instants.iter().map(|t| to_db_string(*t)).collect();
        let written = strings.clone();
        strings.sort();
        assert_eq!(strings, written);
    }

    #[test]
    fn unix_seconds_round_trip() {
        assert_eq!(from_unix_seconds(T).unwrap(), at(T, 0));
        assert_eq!(to_unix_seconds(at(T, 999_000_000)), T);
        assert!(from_unix_seconds(i64::MAX).is_err());
    }

    #[test]
    fn reads_back_what_it_writes() {
        for nanos in [0, 120_000_000, 123_456_789] {
            let ts = at(T, nanos);
            assert_eq!(parse_db_string(&to_db_string(ts)).unwrap(), ts);
        }
        let ts = now();
        assert_eq!(parse_db_string(&to_db_string(ts)).unwrap(), ts);
    }

    #[test]
    fn reads_rfc3339_with_z_or_an_offset() {
        assert_eq!(parse_db_string("2026-01-02T03:04:05Z").unwrap(), at(T, 0));
        assert_eq!(
            parse_db_string("2026-01-02T03:04:05.250Z").unwrap(),
            at(T, 250_000_000)
        );
        assert_eq!(
            parse_db_string("2026-01-02T05:04:05+02:00").unwrap(),
            at(T, 0)
        );
    }

    #[test]
    fn reads_the_sqlite_default_as_utc() {
        assert_eq!(parse_db_string("2026-01-02 03:04:05").unwrap(), at(T, 0));
    }

    #[test]
    fn rejects_other_text() {
        for bad in [
            "",
            "yesterday",
            "2026-01-02",
            "2026-01-02 03:04",
            "2026-13-02T03:04:05Z",
        ] {
            assert!(parse_db_string(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn durations_add_to_and_subtract_from_timestamps() {
        let ts = at(T, 0);
        assert_eq!(ts - Duration::minutes(15), at(T - 900, 0));
        assert_eq!(ts + Duration::days(1), at(T + 86_400, 0));
        assert_eq!(ts - (ts - Duration::minutes(5)), Duration::minutes(5));
    }

    #[test]
    fn displays_minutes_in_utc() {
        assert_eq!(to_display_string(at(T, 999)), "2026-01-02 03:04 UTC");
    }
}
