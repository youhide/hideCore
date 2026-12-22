//! Docker's times: RFC 3339, always in UTC from the engine.

use std::time::{SystemTime, UNIX_EPOCH};

/// A moment, since the Unix epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time {
    pub secs: i64,
    pub nanos: u32,
}

impl Time {
    pub fn now() -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            secs: i64::try_from(since.as_secs()).unwrap_or(i64::MAX),
            nanos: since.subsec_nanos(),
        }
    }

    /// Reads `2026-12-21T21:52:20.099689306Z`, or with an offset such as
    /// `+02:00` instead of the `Z`.
    pub fn parse(text: &str) -> Option<Self> {
        let number = |range: std::ops::Range<usize>| -> Option<i64> {
            let digits = text.get(range)?;
            digits
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| digits.parse().ok())?
        };
        let bytes = text.as_bytes();
        let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
        if !marks.iter().all(|(at, mark)| bytes.get(*at) == Some(mark)) {
            return None;
        }
        let days = days_since_epoch(number(0..4)?, number(5..7)?, number(8..10)?);
        let secs = days * 86_400 + number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?;
        let mut rest = text.get(19..)?;
        let mut nanos = 0;
        if let Some(fraction) = rest.strip_prefix('.') {
            let length = fraction
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(fraction.len());
            nanos = format!("{:0<9.9}", &fraction[..length]).parse().ok()?;
            rest = &fraction[length..];
        }
        let offset = match rest.as_bytes() {
            b"Z" => 0,
            [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
                let part = |range| {
                    rest.get::<std::ops::Range<usize>>(range)?
                        .parse::<i64>()
                        .ok()
                };
                let offset = part(1..3)? * 3600 + part(4..6)? * 60;
                if *sign == b'-' { -offset } else { offset }
            }
            _ => return None,
        };
        Some(Self {
            secs: secs - offset,
            nanos,
        })
    }
}

/// Days from 1970-01-01 to a date of the Gregorian calendar.
fn days_since_epoch(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so that the leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_s_times() {
        let secs = |text| Time::parse(text).map(|time| time.secs);
        assert_eq!(secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(secs("2000-02-29T12:00:00Z"), Some(951_825_600));
        assert_eq!(secs("2026-12-21T21:52:20Z"), Some(1_797_889_940));
        assert_eq!(secs("2026-12-21T23:52:20+02:00"), Some(1_797_889_940));
        // How Docker writes "never".
        assert!(secs("0001-01-01T00:00:00Z").unwrap() < 0);
        let time = Time::parse("2026-12-21T21:52:20.0996Z").unwrap();
        assert_eq!(time.nanos, 99_600_000);
    }

    #[test]
    fn other_text_is_no_time() {
        for text in [
            "",
            "hello",
            "2026-12-21",
            "2026-12-21T21:52:20",
            "2026-1a-21T21:52:20Z",
        ] {
            assert_eq!(Time::parse(text), None, "{text:?}");
        }
    }
}
