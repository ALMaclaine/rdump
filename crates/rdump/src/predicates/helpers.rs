//! Shared parsing helpers for size and time predicate values.

use anyhow::{Context as _, Result, anyhow};
use jiff::{Timestamp, civil, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PredicateOperator {
    GreaterThan,
    LessThan,
    Equal,
}

impl PredicateOperator {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            PredicateOperator::GreaterThan => ">",
            PredicateOperator::LessThan => "<",
            PredicateOperator::Equal => "=",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ParsedSizePredicate {
    pub operator: PredicateOperator,
    pub raw_value: String,
    pub numeric_value: f64,
    pub unit: String,
    pub target_size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ParsedTimeValue {
    Relative {
        amount: u64,
        unit: String,
        seconds: u64,
    },
    Absolute {
        raw: String,
        granularity: String,
        unix_millis: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ParsedModifiedPredicate {
    pub operator: PredicateOperator,
    pub raw_value: String,
    pub value: ParsedTimeValue,
}

pub(crate) fn parse_and_compare_size(file_size: u64, query: &str) -> Result<bool> {
    let parsed = parse_size_predicate(query)?;

    match parsed.operator {
        PredicateOperator::GreaterThan => Ok(file_size > parsed.target_size_bytes),
        PredicateOperator::LessThan => Ok(file_size < parsed.target_size_bytes),
        PredicateOperator::Equal => Ok(file_size == parsed.target_size_bytes),
    }
}

pub(crate) fn parse_and_compare_time(modified_time: SystemTime, query: &str) -> Result<bool> {
    let parsed = parse_modified_predicate(query)?;
    let threshold_time = threshold_system_time(&parsed.value)?;

    match parsed.operator {
        PredicateOperator::GreaterThan => Ok(modified_time > threshold_time),
        PredicateOperator::LessThan => Ok(modified_time < threshold_time),
        PredicateOperator::Equal => {
            if matches!(
                parsed.value,
                ParsedTimeValue::Absolute {
                    ref granularity, ..
                } if granularity == "date"
            ) {
                // A time outside jiff's range (years beyond ±9999) cannot share a date with
                // the threshold, which parsing keeps in range.
                Ok(matches!(
                    (local_date(modified_time), local_date(threshold_time)),
                    (Some(modified), Some(threshold)) if modified == threshold
                ))
            } else {
                Ok(modified_time == threshold_time)
            }
        },
    }
}

pub(crate) fn parse_size_predicate(query: &str) -> Result<ParsedSizePredicate> {
    let query = query.trim();
    let (operator, size_str) = parse_operator_prefix(query)?;
    let size_str = size_str.trim().to_lowercase();
    let (num_str, unit) = size_str.split_at(
        size_str
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(size_str.len()),
    );

    let numeric_value = num_str.parse::<f64>().with_context(|| {
        format!("Invalid size value '{query}': expected a number such as >10kb")
    })?;
    let unit = unit.trim().to_string();
    let multiplier = match unit.as_str() {
        "b" | "" => 1.0,
        "kb" | "k" => 1024.0,
        "mb" | "m" => 1024.0 * 1024.0,
        "gb" | "g" => 1024.0 * 1024.0 * 1024.0,
        _ => return Err(anyhow!("invalid size unit: {unit}")),
    };

    Ok(ParsedSizePredicate {
        operator,
        raw_value: query.to_string(),
        numeric_value,
        unit,
        target_size_bytes: size_in_bytes(numeric_value * multiplier)?,
    })
}

/// Convert a non-negative byte count computed in floating point to whole bytes.
///
/// Fractional bytes are truncated (`1.5b` is 1 byte); sizes that are not finite or do
/// not fit in `u64` are rejected rather than silently saturated (Rust-OE INPUT-3).
fn size_in_bytes(bytes: f64) -> Result<u64> {
    // 2^64 is exactly representable; any finite value below it truncates into u64.
    const U64_LIMIT: f64 = 1.844_674_407_370_955_2e19;
    if !bytes.is_finite() || bytes < 0.0 || bytes >= U64_LIMIT {
        return Err(anyhow!("size value is out of range"));
    }
    #[expect(
        clippy::as_conversions,
        reason = "std has no f64->u64 TryFrom; the value is checked finite and in [0, 2^64) above"
    )]
    let truncated = bytes as u64;
    Ok(truncated)
}

pub(crate) fn parse_modified_predicate(query: &str) -> Result<ParsedModifiedPredicate> {
    let query = query.trim();
    let (operator, time_str) = parse_operator_prefix(query)?;
    let time_str = time_str.trim();

    let value = if let Ok(relative) = parse_relative_time(time_str) {
        ParsedTimeValue::Relative {
            amount: relative.amount,
            unit: relative.unit,
            seconds: relative.seconds,
        }
    } else if let Ok((datetime, granularity)) = parse_absolute_time(time_str) {
        ParsedTimeValue::Absolute {
            raw: time_str.to_string(),
            granularity,
            unix_millis: datetime
                .duration_since(UNIX_EPOCH)
                .map_err(|err| anyhow!("absolute date must not be before the unix epoch ({err})"))
                .and_then(|duration| {
                    i64::try_from(duration.as_millis())
                        .map_err(|err| anyhow!("absolute date is out of range: {err}"))
                })?,
        }
    } else {
        return Err(anyhow!("invalid date format: '{time_str}'"));
    };

    Ok(ParsedModifiedPredicate {
        operator,
        raw_value: query.to_string(),
        value,
    })
}

fn parse_operator_prefix(query: &str) -> Result<(PredicateOperator, &str)> {
    let (op, remainder) = if query.starts_with(['>', '<', '=']) {
        query.split_at(1)
    } else {
        ("=", query)
    };

    let operator = match op {
        ">" => PredicateOperator::GreaterThan,
        "<" => PredicateOperator::LessThan,
        "=" => PredicateOperator::Equal,
        _ => return Err(anyhow!("invalid operator: {op}")),
    };

    Ok((operator, remainder))
}

/// A parsed relative time such as `10d`.
struct RelativeTime {
    /// Number of units as written.
    amount: u64,
    /// Unit suffix (`s`, `m`, `h`, `d`, `w`, `y`).
    unit: String,
    /// Total span in seconds.
    seconds: u64,
}

fn parse_relative_time(time_str: &str) -> Result<RelativeTime> {
    let (num_str, unit) = time_str.split_at(
        time_str
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(time_str.len()),
    );
    let amount = num_str.parse::<u64>()?;
    let unit = unit.trim().to_string();
    let multiplier = match unit.as_str() {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 86400 * 7,
        "y" => 86400 * 365,
        _ => return Err(anyhow!("invalid time unit")),
    };
    let seconds = amount
        .checked_mul(multiplier)
        .ok_or_else(|| anyhow!("relative time is out of range"))?;
    Ok(RelativeTime {
        amount,
        unit,
        seconds,
    })
}

/// The calendar date of `time` in the system time zone, or `None` outside jiff's range.
fn local_date(time: SystemTime) -> Option<civil::Date> {
    let timestamp = Timestamp::try_from(time).ok()?;
    Some(timestamp.to_zoned(TimeZone::system()).date())
}

/// Parses `YYYY-MM-DD HH:MM:SS` (granularity `datetime`) or `YYYY-MM-DD` (`date`) as a local
/// time in the system time zone.
///
/// The rules are the ones chrono's `%Y-%m-%d %H:%M:%S` / `%Y-%m-%d` parser applied before rdump
/// moved to jiff, so existing queries keep their meaning: an unsigned year has one to four
/// digits and a signed one any number; month, day, hour, minute and second have one or two
/// digits; whitespace is skipped before each number and at the space between date and time,
/// but not before a `-` or `:`; nothing may follow. A second of `60` is a leap second: it means
/// `:59` plus one second. A local time that falls in a DST gap or repeats in a fold is
/// rejected. Years beyond ±9999, which jiff cannot represent, are rejected too (chrono
/// accepted them up to ±262143).
fn parse_absolute_time(time_str: &str) -> Result<(SystemTime, String)> {
    parse_absolute_time_in(time_str, &TimeZone::system())
}

/// [`parse_absolute_time`] with `local` as the local time zone.
fn parse_absolute_time_in(time_str: &str, local: &TimeZone) -> Result<(SystemTime, String)> {
    let (fields, granularity) = if let Some(fields) = AbsoluteFields::scan(time_str, true) {
        (fields, "datetime")
    } else if let Some(fields) = AbsoluteFields::scan(time_str, false) {
        (fields, "date")
    } else {
        return Err(anyhow!("invalid absolute date format"));
    };
    let year = i16::try_from(fields.year).context("invalid absolute date format")?;
    let date =
        civil::Date::new(year, fields.month, fields.day).context("invalid absolute date format")?;
    let leap_second = fields.second == 60;
    let second = if leap_second { 59 } else { fields.second };
    let time = civil::Time::new(fields.hour, fields.minute, second, 0)
        .context("invalid absolute date format")?;
    let zoned = local
        .to_ambiguous_zoned(date.to_datetime(time))
        .unambiguous()
        .context("failed to convert to local time")?;
    let mut instant = zoned.timestamp();
    if leap_second {
        instant = instant
            .checked_add(jiff::SignedDuration::from_secs(1))
            .context("invalid absolute date format")?;
    }
    Ok((SystemTime::from(instant), granularity.to_string()))
}

/// The numeric fields of an absolute `modified:` value, before calendar validation.
struct AbsoluteFields {
    /// Year as written (sign included).
    year: i64,
    /// Month, 1-12.
    month: i8,
    /// Day, 1-31 (checked against the month later).
    day: i8,
    /// Hour, 0-23.
    hour: i8,
    /// Minute, 0-59.
    minute: i8,
    /// Second, 0-60 (60 is a leap second).
    second: i8,
}

impl AbsoluteFields {
    /// Scans `YYYY-MM-DD`, followed by ` HH:MM:SS` when `with_time`; see [`parse_absolute_time`].
    fn scan(text: &str, with_time: bool) -> Option<Self> {
        let mut rest = text;
        let year = scan_year(&mut rest)?;
        rest = rest.strip_prefix('-')?;
        let month = scan_field(&mut rest, 1, 12)?;
        rest = rest.strip_prefix('-')?;
        let day = scan_field(&mut rest, 1, 31)?;
        let (hour, minute, second) = if with_time {
            rest = rest.trim_start();
            let hour = scan_field(&mut rest, 0, 23)?;
            rest = rest.strip_prefix(':')?;
            let minute = scan_field(&mut rest, 0, 59)?;
            rest = rest.strip_prefix(':')?;
            (hour, minute, scan_field(&mut rest, 0, 60)?)
        } else {
            (0, 0, 0)
        };
        rest.is_empty().then_some(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }
}

/// Skips leading whitespace, then consumes one to `max_digits` ASCII digits.
fn scan_digits(rest: &mut &str, max_digits: usize) -> Option<i64> {
    *rest = rest.trim_start();
    scan_digits_here(rest, max_digits)
}

/// Consumes one to `max_digits` ASCII digits at the very start of `rest`.
fn scan_digits_here(rest: &mut &str, max_digits: usize) -> Option<i64> {
    let text = *rest;
    let len = text
        .bytes()
        .take(max_digits)
        .take_while(u8::is_ascii_digit)
        .count();
    if len == 0 {
        return None;
    }
    let (digits, tail) = text.split_at(len);
    let value = digits.parse::<i64>().ok()?;
    *rest = tail;
    Some(value)
}

/// A year: an explicit `+`/`-` sign followed by any number of digits, or one to four digits.
fn scan_year(rest: &mut &str) -> Option<i64> {
    let text = rest.trim_start();
    if let Some(unsigned) = text.strip_prefix('-') {
        let mut tail = unsigned;
        let value = scan_digits_here(&mut tail, usize::MAX)?;
        *rest = tail;
        value.checked_neg()
    } else if let Some(unsigned) = text.strip_prefix('+') {
        let mut tail = unsigned;
        let value = scan_digits_here(&mut tail, usize::MAX)?;
        *rest = tail;
        Some(value)
    } else {
        *rest = text;
        scan_digits(rest, 4)
    }
}

/// A one- or two-digit field within `min..=max`.
fn scan_field(rest: &mut &str, min: i8, max: i8) -> Option<i8> {
    let value = i8::try_from(scan_digits(rest, 2)?).ok()?;
    (min..=max).contains(&value).then_some(value)
}

fn threshold_system_time(value: &ParsedTimeValue) -> Result<SystemTime> {
    Ok(match value {
        ParsedTimeValue::Relative { seconds, .. } => SystemTime::now()
            .checked_sub(Duration::from_secs(*seconds))
            .ok_or_else(|| anyhow!("time calculation underflow"))?,
        ParsedTimeValue::Absolute { unix_millis, .. } => u64::try_from(*unix_millis)
            .ok()
            .and_then(|millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis)))
            .ok_or_else(|| anyhow!("absolute date is out of range"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A named zone from the time zone database the tests run against.
    fn zone(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap_or_else(|error| panic!("time zone {name}: {error}"))
    }

    /// Unix seconds of `text` parsed as an absolute `modified:` value in `zone`.
    fn seconds_in(text: &str, zone: &TimeZone) -> Option<i64> {
        let (time, _) = parse_absolute_time_in(text, zone).ok()?;
        let timestamp = Timestamp::try_from(time).ok()?;
        Some(timestamp.as_second())
    }

    #[test]
    fn absolute_values_accept_the_forms_chrono_accepted() {
        let utc = TimeZone::UTC;
        let midnight = Some(1_704_067_200); // 2024-01-01T00:00:00Z
        for text in [
            "2024-01-01",
            "2024-1-1",
            "2024- 1-01",
            "2024-01- 1",
            "+2024-01-01",
            "+0002024-01-01",
            "2024-01-01 00:00:00",
            "2024-01-01  0:0:0",
            "2024-01-01\t00: 00: 00",
            "2024-01-0100:00:00",
        ] {
            assert_eq!(
                seconds_in(text, &utc),
                midnight,
                "{text:?} should be accepted"
            );
        }
        for text in [
            "2024 -01-01",
            "2024-01 -01",
            "+ 2024-01-01",
            "02024-01-01",
            "2024-01-01 00 :00:00",
            "2024-01-01 00:00",
            "2024-01-01 00:00:00Z",
            "2024-01-01 00:00:00.5",
            "2024-01-01x",
            "2024/01/01",
            "",
        ] {
            assert_eq!(seconds_in(text, &utc), None, "{text:?} should be rejected");
        }
    }

    #[test]
    fn invalid_calendar_dates_and_times_are_rejected() {
        let utc = TimeZone::UTC;
        for text in [
            "2024-02-30",
            "2023-02-29",
            "2024-13-01",
            "2024-00-10",
            "2024-04-31",
            "2024-01-01 24:00:00",
            "2024-01-01 23:60:00",
            "2024-01-01 23:59:61",
        ] {
            assert_eq!(seconds_in(text, &utc), None, "{text:?} should be rejected");
        }
        assert_eq!(seconds_in("2024-02-29", &utc), Some(1_709_164_800));
        let error = parse_modified_predicate("2024-02-30").unwrap_err();
        assert_eq!(error.to_string(), "invalid date format: '2024-02-30'");
    }

    #[test]
    fn a_leap_second_is_the_first_second_of_the_next_minute() {
        let utc = TimeZone::UTC;
        assert_eq!(
            seconds_in("2016-12-31 23:59:60", &utc),
            seconds_in("2017-01-01 00:00:00", &utc)
        );
        assert_eq!(
            seconds_in("2024-03-10 12:30:60", &utc),
            seconds_in("2024-03-10 12:31:00", &utc)
        );
    }

    #[test]
    fn local_times_in_a_dst_gap_or_fold_are_rejected() {
        let new_york = zone("America/New_York");
        // 2024-03-10: clocks jump from 02:00 EST to 03:00 EDT, so 02:30 never happens.
        assert_eq!(seconds_in("2024-03-10 02:30:00", &new_york), None);
        // 2024-11-03: 01:30 happens twice (EDT, then EST).
        assert_eq!(seconds_in("2024-11-03 01:30:00", &new_york), None);
        // Either side of the gap resolves, and the date itself starts at a real midnight.
        assert_eq!(
            seconds_in("2024-03-10 01:59:59", &new_york),
            Some(1_710_053_999)
        );
        assert_eq!(
            seconds_in("2024-03-10 03:00:00", &new_york),
            Some(1_710_054_000)
        );
        assert_eq!(seconds_in("2024-03-10", &new_york), Some(1_710_046_800));
        // A leap second just before the gap lands on its far side.
        assert_eq!(
            seconds_in("2024-03-10 01:59:60", &new_york),
            Some(1_710_054_000)
        );
    }

    #[test]
    fn midnight_transitions_follow_the_time_zone_database() {
        // These four days are where chrono's local time zone disagreed with the tzdb.
        // Brazil began DST at 00:00 on 2018-11-04: that midnight never happened.
        assert_eq!(seconds_in("2018-11-04", &zone("America/Sao_Paulo")), None);
        // Brazil ended DST at 00:00 on 1987-02-14: 00:00 -03 happened once.
        assert_eq!(
            seconds_in("1987-02-14", &zone("America/Sao_Paulo")),
            Some(540_270_000)
        );
        // Lord Howe moved from +10:00 to +10:30 at 00:00 on 1981-03-01.
        assert_eq!(seconds_in("1981-03-01", &zone("Australia/Lord_Howe")), None);
        // Britain kept +01:00 across 1968-10-27 (only the DST flag changed).
        assert_eq!(
            seconds_in("1968-10-27", &zone("Europe/London")),
            Some(-37_242_000)
        );
    }

    #[test]
    fn years_jiff_cannot_represent_are_rejected() {
        let utc = TimeZone::UTC;
        assert_eq!(seconds_in("9999-12-30", &utc), Some(253_402_128_000));
        assert_eq!(seconds_in("+10000-01-01", &utc), None);
        assert_eq!(seconds_in("+262143-01-01", &utc), None);
        assert_eq!(seconds_in("+99999999999999999999-01-01", &utc), None);
    }

    #[test]
    fn dates_before_the_epoch_keep_their_error() {
        let error = parse_modified_predicate("1900-01-01").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("absolute date must not be before the unix epoch ("),
            "{error}"
        );
    }

    #[test]
    fn an_equal_date_never_matches_a_time_outside_the_representable_range() {
        let far_future = UNIX_EPOCH + Duration::from_secs(400_000_000_000);
        assert_eq!(local_date(far_future), None);
        assert!(!parse_and_compare_time(far_future, "=2024-01-01").unwrap());
    }

    #[test]
    fn test_parse_and_compare_size_invalid_unit() {
        let result = parse_and_compare_size(1000, "100xyz");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("invalid size unit")
        );
    }

    #[test]
    fn test_parse_and_compare_size_operators() {
        assert!(parse_and_compare_size(1000, ">500").unwrap());
        assert!(parse_and_compare_size(1000, "<2000").unwrap());
        assert!(parse_and_compare_size(1000, "=1000").unwrap());
        assert!(!parse_and_compare_size(1000, ">1000").unwrap());
        assert!(!parse_and_compare_size(1000, "<1000").unwrap());
    }

    #[test]
    fn test_parse_and_compare_time_exact_match() {
        let now = SystemTime::now();
        let result = parse_and_compare_time(now, "<1d");
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_and_compare_time_comparison_operators() {
        let now = SystemTime::now();
        assert!(parse_and_compare_time(now, "<1d").is_ok());
        assert!(parse_and_compare_time(now, ">0s").is_ok());
    }

    #[test]
    fn test_parse_relative_time_all_units() {
        let now = SystemTime::now();
        assert!(parse_and_compare_time(now, "<10s").is_ok());
        assert!(parse_and_compare_time(now, "<10m").is_ok());
        assert!(parse_and_compare_time(now, "<10h").is_ok());
        assert!(parse_and_compare_time(now, "<10d").is_ok());
        assert!(parse_and_compare_time(now, "<10w").is_ok());
        assert!(parse_and_compare_time(now, "<1y").is_ok());
    }

    #[test]
    fn test_parse_and_compare_size_all_units() {
        assert!(parse_and_compare_size(1000, "=1000b").unwrap());
        assert!(parse_and_compare_size(1024, "=1kb").unwrap());
        assert!(parse_and_compare_size(1024, "=1k").unwrap());
        assert!(parse_and_compare_size(1024 * 1024, "=1mb").unwrap());
        assert!(parse_and_compare_size(1024 * 1024, "=1m").unwrap());
        assert!(parse_and_compare_size(1024 * 1024 * 1024, "=1gb").unwrap());
        assert!(parse_and_compare_size(1024 * 1024 * 1024, "=1g").unwrap());
    }

    #[test]
    fn test_parse_and_compare_time_with_exact_datetime() {
        let now = SystemTime::now();
        let result = parse_and_compare_time(now, "=2024-01-01 12:00:00");
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_and_compare_time_date_only_equality() {
        let now = SystemTime::now();
        let result = parse_and_compare_time(now, "=2024-01-01");
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_size_predicate_retains_units() {
        let parsed = parse_size_predicate(">1.5mb").unwrap();
        assert_eq!(parsed.operator.as_str(), ">");
        assert_eq!(parsed.numeric_value, 1.5);
        assert_eq!(parsed.unit, "mb");
        assert_eq!(parsed.target_size_bytes, 1_572_864);
    }

    #[test]
    fn test_parse_modified_predicate_reports_relative_shape() {
        let parsed = parse_modified_predicate("<7d").unwrap();
        assert_eq!(parsed.operator.as_str(), "<");
        match parsed.value {
            ParsedTimeValue::Relative { amount, unit, .. } => {
                assert_eq!(amount, 7);
                assert_eq!(unit, "d");
            },
            other => panic!("expected relative time, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_modified_predicate_reports_absolute_shape() {
        let parsed = parse_modified_predicate("=2024-01-01").unwrap();
        match parsed.value {
            ParsedTimeValue::Absolute { granularity, .. } => {
                assert_eq!(granularity, "date");
            },
            other => panic!("expected absolute time, got {other:?}"),
        }
    }

    #[test]
    fn test_relative_time_overflow_is_an_error() {
        let err = parse_modified_predicate("<18446744073709551615y")
            .expect_err("amount * unit seconds overflows u64");
        assert!(
            err.to_string().contains("invalid date format"),
            "overflow must surface as an invalid value: {err}"
        );
    }

    #[test]
    fn test_size_out_of_range_is_an_error() {
        let huge = format!(">{}gb", "9".repeat(400));
        assert!(
            parse_size_predicate(&huge).is_err(),
            "non-finite size must be rejected"
        );
        assert_eq!(
            parse_size_predicate("=1.5b")
                .expect("fractional bytes parse")
                .target_size_bytes,
            1,
            "fractional bytes truncate"
        );
    }
}
