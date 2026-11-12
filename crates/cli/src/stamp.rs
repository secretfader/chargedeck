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
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0);
    rfc3339(seconds)
}

/// Format a count of seconds since the epoch as UTC.
pub fn rfc3339(epoch_seconds: i64) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    let rest = epoch_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rest / 3600, (rest % 3600) / 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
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
    fn now_is_this_century_and_the_right_shape() {
        let stamp = now();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.starts_with("20"), "{stamp} does not look like now");
        assert!(stamp.ends_with('Z'));
    }
}
