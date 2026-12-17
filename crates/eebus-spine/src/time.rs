//! `xs:duration` and `xs:dateTime` values as SPINE uses them, e.g. in
//! `maxResponseDelay`, time periods and heartbeat timestamps.

use core::fmt::Write as _;
use core::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 86_400;

/// Parses an `xs:duration` without years and months, e.g. `PT10S` or `P1DT2H`, as
/// used for `maxResponseDelay`. Unlike `xs:duration`, every unit may have a
/// fraction, e.g. `PT0.5H`. Durations longer than [`Duration::MAX`] are refused.
#[must_use]
pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.strip_prefix('P')?;
    let (date, time) = match text.split_once('T') {
        // A `T` must be followed by at least one time component.
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (text, ""),
    };
    if date.is_empty() && time.is_empty() {
        return None;
    }
    let mut seconds = 0.0;
    for (part, units) in [
        (date, &[('D', 86_400.0)][..]),
        (time, &[('H', 3_600.0), ('M', 60.0), ('S', 1.0)][..]),
    ] {
        let mut rest = part;
        for (unit, factor) in units {
            if let Some((number, tail)) = rest.split_once(*unit) {
                seconds += unsigned_decimal(number)? * factor;
                rest = tail;
            }
        }
        if !rest.is_empty() {
            return None;
        }
    }
    Duration::try_from_secs_f64(seconds).ok()
}

/// A number of an `xs:duration`: digits with an optional fraction, e.g. `5`, `0.5`,
/// `.5` or `5.`, but no sign, exponent, `inf` or `NaN` as `f64` parsing accepts.
fn unsigned_decimal(text: &str) -> Option<f64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return None;
    }
    text.parse().ok()
}

/// Formats a duration as `xs:duration` with days, hours, minutes and seconds, e.g.
/// `PT2H` or `P1DT30M`.
#[must_use]
pub fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let days = total / SECONDS_PER_DAY;
    let hours = total % SECONDS_PER_DAY / 3_600;
    let minutes = total % 3_600 / 60;
    let seconds = total % 60;
    let nanos = duration.subsec_nanos();
    let mut text = String::from("P");
    // Writing to a String cannot fail.
    if days > 0 {
        let _ = write!(text, "{days}D");
    }
    if days == 0 || hours > 0 || minutes > 0 || seconds > 0 || nanos > 0 {
        text.push('T');
        if hours > 0 {
            let _ = write!(text, "{hours}H");
        }
        if minutes > 0 {
            let _ = write!(text, "{minutes}M");
        }
        if seconds > 0 || nanos > 0 || (days == 0 && hours == 0 && minutes == 0) {
            let _ = write!(text, "{seconds}");
            if nanos > 0 {
                let fraction = format!("{nanos:09}");
                let _ = write!(text, ".{}", fraction.trim_end_matches('0'));
            }
            text.push('S');
        }
    }
    text
}

/// Formats a point in time as UTC `xs:dateTime`, e.g. `2026-12-03T10:15:00Z`.
#[must_use]
pub fn format_date_time(time: SystemTime) -> String {
    let (seconds, millis) = match time.duration_since(UNIX_EPOCH) {
        Ok(since) => (
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX),
            since.subsec_millis(),
        ),
        Err(before) => (
            i64::try_from(before.duration().as_secs()).map_or(i64::MIN, |s| -s),
            0,
        ),
    };
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (of_day / 3_600, of_day % 3_600 / 60, of_day % 60);
    let mut text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
    if millis > 0 {
        let _ = write!(text, ".{millis:03}");
    }
    text.push('Z');
    text
}

/// Parses an `xs:dateTime`, e.g. `2026-12-03T10:15:00Z` or
/// `2026-12-03T11:15:00.5+01:00`. A value without time zone is taken as UTC.
#[must_use]
pub fn parse_date_time(text: &str) -> Option<SystemTime> {
    let (date, time) = text.split_once('T')?;
    let mut date_parts = date.splitn(3, '-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    // The zone: `Z`, `+hh:mm`, `-hh:mm` or nothing.
    let (clock, offset) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, 0)
    } else if let Some(position) = time.rfind(['+', '-']) {
        let (clock, zone) = time.split_at(position);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let (hours, minutes) = zone.get(1..)?.split_once(':')?;
        // xs:dateTime: at most 14 hours from UTC.
        let minutes = match (hours.parse::<i64>().ok()?, minutes.parse::<i64>().ok()?) {
            (hours @ 0..=13, minutes @ 0..=59) | (hours @ 14, minutes @ 0) => hours * 60 + minutes,
            _ => return None,
        };
        (clock, sign * minutes * 60)
    } else {
        (time, 0)
    };
    let mut clock_parts = clock.splitn(3, ':');
    let hour: i64 = clock_parts.next()?.parse().ok()?;
    let minute: i64 = clock_parts.next()?.parse().ok()?;
    let seconds = clock_parts.next()?;
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let second: i64 = second.parse().ok()?;
    let nanos: u64 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<9}").get(..9)?.parse().ok()?
    };
    let valid = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && (0..=24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..=60).contains(&second);
    if !valid {
        return None;
    }
    // The year is unbounded, so the day count may overflow; the rest is in range.
    let since_epoch = days_from_civil(year, month, day)?
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second - offset)?;
    let whole = Duration::from_secs(since_epoch.unsigned_abs());
    let start = if since_epoch >= 0 {
        UNIX_EPOCH.checked_add(whole)
    } else {
        UNIX_EPOCH.checked_sub(whole)
    };
    start?.checked_add(Duration::from_nanos(nanos))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm), or
/// `None` if they overflow. `month` and `day` must be in range.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era.checked_mul(146_097)?.checked_add(day_of_era - 719_468)
}

/// The date of a day since 1970-01-01 (H. Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("PT10S"), Some(Duration::from_secs(10)));
        assert_eq!(
            parse_duration("PT1M30.5S"),
            Some(Duration::from_millis(90_500))
        );
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::from_secs(93_600)));
        assert_eq!(parse_duration("10S"), None);
        assert_eq!(parse_duration("PT10X"), None);
    }

    #[test]
    fn durations_need_xs_duration_numbers() {
        // Fractions are accepted on every unit, not only on seconds.
        assert_eq!(parse_duration("PT0.5H"), Some(Duration::from_secs(1_800)));
        assert_eq!(parse_duration("PT.5S"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("PT5.S"), Some(Duration::from_secs(5)));
        for text in [
            "P", "PT", "P1DT", "PTS", "PT.S", "PT1e3S", "PTinfS", "PTNaNS", "PT-5S", "PT+5S",
            "P1DT-1H", "PT 5S", "PT1.2.3S",
        ] {
            assert_eq!(parse_duration(text), None, "{text}");
        }
        // Beyond `Duration::MAX`.
        assert_eq!(parse_duration("PT100000000000000000000S"), None);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(Duration::ZERO), "PT0S");
        assert_eq!(format_duration(Duration::from_secs(7_200)), "PT2H");
        assert_eq!(format_duration(Duration::from_secs(90)), "PT1M30S");
        assert_eq!(format_duration(Duration::from_secs(86_400)), "P1D");
        assert_eq!(format_duration(Duration::from_secs(88_200)), "P1DT30M");
        assert_eq!(format_duration(Duration::from_millis(1_500)), "PT1.5S");
        for seconds in [0, 59, 3_600, 86_401, 200_000] {
            let duration = Duration::from_secs(seconds);
            assert_eq!(parse_duration(&format_duration(duration)), Some(duration));
        }
    }

    #[test]
    fn date_times_round_trip() {
        let time = UNIX_EPOCH + Duration::from_secs(1_796_300_000);
        let text = format_date_time(time);
        assert_eq!(text, "2026-12-03T12:13:20Z");
        assert_eq!(parse_date_time(&text), Some(time));
        assert_eq!(
            parse_date_time("2026-12-03T13:13:20.250+01:00"),
            Some(time + Duration::from_millis(250))
        );
        assert_eq!(format_date_time(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            parse_date_time("2000-02-29T00:00:00"),
            Some(UNIX_EPOCH + Duration::from_secs(951_782_400))
        );
        assert_eq!(parse_date_time("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_date_time("PT2M"), None);
    }

    #[test]
    fn out_of_range_date_times_are_refused() {
        assert_eq!(
            parse_date_time("2026-12-03T12:13:20+14:00"),
            Some(UNIX_EPOCH + Duration::from_secs(1_796_300_000 - 14 * 3_600))
        );
        for text in [
            // The year overflows the day count.
            "999999999999999999-01-01T00:00:00Z",
            "9223372036854775807-12-31T00:00:00Z",
            // xs:dateTime zones are at most 14 hours away from UTC.
            "2026-12-03T12:13:20+14:01",
            "2026-12-03T12:13:20-15:00",
            "2026-12-03T12:13:20+01:60",
            "2026-12-03T12:13:20+999999999999999999:00",
        ] {
            assert_eq!(parse_date_time(text), None, "{text}");
        }
    }
}
