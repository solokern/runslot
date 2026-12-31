//! Numbers that people write, on the command line and in configuration files.
//!
//! Each function returns what it wanted if it got something else.

#![forbid(unsafe_code)]

use std::time::Duration;

type Parsed<T> = Result<T, &'static str>;

/// Nobody waits for longer than a year, and everything can still be added up.
const MAX_SECONDS: f64 = 366.0 * 86_400.0;
const GB: f64 = 1_000_000_000.0;

pub(crate) fn seconds(text: &str) -> Parsed<Duration> {
    to_seconds(number(text))
}

pub(crate) fn to_seconds(number: f64) -> Parsed<Duration> {
    let is_fine = (0.0..=MAX_SECONDS).contains(&number);
    let time = is_fine.then(|| Duration::try_from_secs_f64(number).ok());
    time.flatten().ok_or("a number of seconds, up to a year")
}

pub(crate) fn percent(text: &str) -> Parsed<f64> {
    to_percent(number(text))
}

pub(crate) fn to_percent(number: f64) -> Parsed<f64> {
    let is_fine = (0.0..=100.0).contains(&number);
    is_fine
        .then_some(number)
        .ok_or("a percentage from 0 to 100")
}

pub(crate) fn amount(text: &str) -> Parsed<f64> {
    to_amount(number(text))
}

pub(crate) fn to_amount(number: f64) -> Parsed<f64> {
    let is_fine = (0.0..=1_000_000.0).contains(&number);
    is_fine
        .then_some(number)
        .ok_or("a number that is not negative")
}

pub(crate) fn days(text: &str) -> Parsed<f64> {
    to_days(number(text))
}

pub(crate) fn to_days(number: f64) -> Parsed<f64> {
    let is_fine = (0.0..=36_600.0).contains(&number);
    is_fine.then_some(number).ok_or("a number of days")
}

pub(crate) fn count(text: &str) -> Parsed<u32> {
    let count = text.parse().ok().filter(|count| *count > 0);
    count.ok_or("a whole number above 0")
}

/// Gigabytes of 1000 megabytes, like the Finder and most tools on Linux.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "to_amount keeps this between 0 and a petabyte"
)]
pub(crate) fn gb_to_bytes(gb: f64) -> u64 {
    (gb * GB) as u64
}

pub(crate) fn days_to_time(days: f64) -> Duration {
    Duration::try_from_secs_f64(days * 86_400.0).unwrap_or(Duration::MAX)
}

fn number(text: &str) -> f64 {
    // Rust also reads `inf` and `1e9`, which nobody means here.
    let is_plain = text
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-');
    let number = is_plain.then(|| text.parse().ok()).flatten();
    number.unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_numbers_in_range() {
        assert_eq!(seconds("0.25"), Ok(Duration::from_millis(250)));
        assert_eq!(seconds("0"), Ok(Duration::ZERO));
        for bad in ["", "-1", "inf", "NaN", "1e3", "5s", "99999999999", "."] {
            assert!(seconds(bad).is_err(), "{bad}");
            assert!(percent(bad).is_err() && days(bad).is_err(), "{bad}");
        }
        assert!(percent("100").is_ok() && percent("100.1").is_err());
        assert_eq!((count("3"), count("0").is_err()), (Ok(3), true));
        assert!(count("-1").is_err() && count("1.5").is_err());
        assert_eq!(gb_to_bytes(1.5), 1_500_000_000);
        assert_eq!(days_to_time(0.5), Duration::from_secs(43_200));
    }
}
