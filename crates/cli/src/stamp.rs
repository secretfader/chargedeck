//! An RFC 3339 timestamp, without a date library.
//!
//! A capture header wants a date a human can read next to the one they wrote
//! in their bench notes. Epoch seconds would do the job for a program and not
//! for a person, and pulling in a date crate to print one line of UTC is a
//! poor trade. The conversion is Howard Hinnant's `civil_from_days`, which is
//! short enough to read and correct across the whole range.

use std::time::{SystemTime, UNIX_EPOCH};

/// Now, as `2026-11-11T22:30:00Z`.
pub fn now() -> String {
    rfc3339(unix_now())
}

/// Now, as a count of seconds since the epoch.
///
/// What the record stores. A session spans months and gets compared against
/// others, and a plain integer is the only representation of a moment that
/// sorts, subtracts and survives a file without a timezone argument.
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

/// Format a count of seconds since the epoch as UTC.
pub fn rfc3339(epoch_seconds: i64) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    let rest = epoch_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rest / 3600, (rest % 3600) / 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Read `2026-11-12T15:43:28Z` back into seconds since the epoch.
///
/// The inverse of [`rfc3339`], and only as fussy as it needs to be: the only
/// timestamps it is ever given are ones this program wrote into a capture
/// header. It accepts UTC and nothing else, because nothing else is written.
pub fn from_rfc3339(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once('T')?;
    let time = rest.strip_suffix('Z')?;

    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut clock = time.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if clock.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Turn a calendar date into a day count since 1970-01-01.
///
/// Howard Hinnant's `days_from_civil`, the other half of the pair below.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    // Treat March as the first month, so the leap day falls at the end of the
    // year and the rest of this is branch free.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Turn a day count since 1970-01-01 into a calendar date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Shift the epoch to 0000-03-01 so that the leap day lands at the end of
    // the year, which is what makes the rest of this arithmetic branch free.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants_format_correctly() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_000_000_000), "2001-09-09T01:46:40Z");
        // A leap day, which is where this kind of arithmetic usually breaks.
        assert_eq!(rfc3339(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_762_900_000), "2025-11-11T22:26:40Z");
    }

    #[test]
    fn a_timestamp_reads_back_to_the_instant_it_was_written_from() {
        for seconds in [
            0,
            1_000_000_000,
            1_709_164_800,
            1_762_900_000,
            1_763_000_008,
        ] {
            assert_eq!(from_rfc3339(&rfc3339(seconds)), Some(seconds), "{seconds}");
        }
        // The header of a real capture in this repository.
        assert_eq!(
            from_rfc3339("2026-11-12T15:43:28Z").map(rfc3339),
            Some("2026-11-12T15:43:28Z".to_string())
        );
    }

    #[test]
    fn anything_that_is_not_a_utc_timestamp_is_refused() {
        assert_eq!(from_rfc3339("2026-11-12"), None);
        assert_eq!(from_rfc3339("2026-11-12T15:43:28+01:00"), None);
        assert_eq!(from_rfc3339("2026-11-12T15:43Z"), None);
        assert_eq!(from_rfc3339("2026-13-12T15:43:28Z"), None);
        assert_eq!(from_rfc3339("2026-11-12T25:43:28Z"), None);
        assert_eq!(from_rfc3339(""), None);
    }

    #[test]
    fn now_is_this_century_and_the_right_shape() {
        let stamp = now();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.starts_with("20"), "{stamp} does not look like now");
        assert!(stamp.ends_with('Z'));
    }
}
