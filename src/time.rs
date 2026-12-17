use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use chrono_tz::Tz;

const FOLDER_NAME: &str = "%Y%m%d-%H%M%S";
const FOLDER_NAME_LENGTH: usize = "20260101-000000".len();

pub fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn parse(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

pub fn folder_name(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone).format(FOLDER_NAME).to_string()
}

pub fn named_at(name: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(name.get(..FOLDER_NAME_LENGTH)?, FOLDER_NAME).ok()
}

pub fn spoken(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone)
        .format("%a %b %-d, %-I:%M %p")
        .to_string()
}

pub fn parse_length(text: &str) -> Option<Duration> {
    let unit = text.chars().last()?;
    let count: u32 = text.strip_suffix(unit)?.parse().ok()?;
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        _ => return None,
    };
    (count > 0).then(|| Duration::seconds(i64::from(count) * seconds))
}

pub fn length(span: Duration) -> String {
    let seconds = span.num_seconds().max(0);
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn writes_times_for_storage_and_people() {
        let at = Utc.with_ymd_and_hms(2026, 12, 7, 14, 5, 9).unwrap();
        let zone = chrono_tz::America::Chicago;
        assert_eq!(stamp(at), "2026-12-07T14:05:09Z");
        assert_eq!(parse("2026-12-07T08:05:09-06:00"), Some(at));
        assert_eq!(folder_name(at, zone), "20261207-080509");
        let local = Some(at.with_timezone(&zone).naive_local());
        assert_eq!(named_at("20261207-080509"), local);
        assert_eq!(named_at("20261207-080509.agent-3.jsonl"), local);
        assert_eq!(named_at("58.log"), None);
        assert_eq!(named_at("my-important-notes.txt"), None);
        assert_eq!(spoken(at, zone), "Mon Dec 7, 8:05 AM");
    }

    #[test]
    fn writes_lengths_for_people() {
        assert_eq!(length(Duration::seconds(59)), "59s");
        assert_eq!(length(Duration::seconds(61)), "1m");
        assert_eq!(length(Duration::seconds(7260)), "2h 1m");
    }

    #[test]
    fn reads_lengths_people_write() {
        assert_eq!(parse_length("90s"), Some(Duration::seconds(90)));
        assert_eq!(parse_length("45m"), Some(Duration::minutes(45)));
        assert_eq!(parse_length("3h"), Some(Duration::hours(3)));
        assert_eq!(parse_length("30d"), Some(Duration::days(30)));
        for wrong in [
            "", "3", "h", "0h", "-1h", "1.5h", "3 h", "3w", "1h 30m", "3é",
        ] {
            assert_eq!(parse_length(wrong), None, "{wrong}");
        }
    }
}
