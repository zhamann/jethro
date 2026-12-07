use chrono::{DateTime, SecondsFormat, Utc};
use chrono_tz::Tz;

pub fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn parse(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

pub fn folder_name(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone).format("%Y%m%d-%H%M%S").to_string()
}

pub fn local(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone)
        .to_rfc3339_opts(SecondsFormat::Secs, false)
}

pub fn spoken(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone)
        .format("%a %b %-d, %-I:%M %p")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn writes_times_for_storage_and_people() {
        let at = Utc.with_ymd_and_hms(2026, 12, 7, 14, 5, 9).unwrap();
        assert_eq!(stamp(at), "2026-12-07T14:05:09Z");
        assert_eq!(parse("2026-12-07T08:05:09-06:00"), Some(at));
        let zone = chrono_tz::America::Chicago;
        assert_eq!(folder_name(at, zone), "20261207-080509");
        assert_eq!(local(at, zone), "2026-12-07T08:05:09-06:00");
        assert_eq!(spoken(at, zone), "Mon Dec 7, 8:05 AM");
    }
}
