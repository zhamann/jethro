use std::time::Duration;

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

const FOLDER_NAME: &str = "%Y%m%d-%H%M%S";
const FOLDER_NAME_LENGTH: usize = "20260101-000000".len();
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const JUST_PASSED: SignedDuration = SignedDuration::from_mins(10);

pub fn folder_name(at: Timestamp, zone: &TimeZone) -> String {
    zone.to_datetime(at).strftime(FOLDER_NAME).to_string()
}

pub fn named_at(name: &str) -> Option<DateTime> {
    DateTime::strptime(FOLDER_NAME, name.get(..FOLDER_NAME_LENGTH)?).ok()
}

pub fn spoken(at: Timestamp, zone: &TimeZone) -> String {
    zone.to_datetime(at)
        .strftime("%a %b %-d, %-I:%M %p")
        .to_string()
}

pub fn read_moment(text: &str, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let text = text
        .to_lowercase()
        .replace(" am", "am")
        .replace(" pm", "pm");
    let (mut month, mut day, mut year, mut time) = (None, None, None, None);
    for word in text.split([' ', ',']).filter(|word| !word.is_empty()) {
        if let Some(index) = MONTHS.iter().position(|name| word.starts_with(name)) {
            month = i8::try_from(index + 1).ok();
        } else if let Some(found) = clock_time(word.trim_end_matches('.')) {
            time = Some(found);
            break;
        } else if let Ok(number) = word
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse::<u32>()
        {
            match i8::try_from(number) {
                Ok(number) if number <= 31 => day = Some(number),
                _ => year = i16::try_from(number).ok(),
            }
        } else if word != "at" {
            return None;
        }
    }
    let time = time?;
    let today = zone.to_datetime(now).date();
    let on = |date: Date| zone.to_timestamp(date.to_datetime(time)).ok();
    let (date, next) = match (month.zip(day), year) {
        (Some((month, day)), Some(year)) => return on(Date::new(year, month, day).ok()?),
        (Some((month, day)), None) => (
            Date::new(today.year(), month, day).ok()?,
            Date::new(today.year() + 1, month, day),
        ),
        (None, _) => (today, today.tomorrow()),
    };
    let at = on(date)?;
    if at < now - JUST_PASSED {
        return on(next.ok()?);
    }
    Some(at)
}

fn clock_time(word: &str) -> Option<Time> {
    let (clock, afternoon) = match word.strip_suffix("am") {
        Some(clock) => (clock, 0),
        None => (word.strip_suffix("pm")?, 12),
    };
    let (hour, minute) = clock.split_once(':').unwrap_or((clock, "0"));
    let hour: i8 = hour.parse().ok().filter(|hour| (1..=12).contains(hour))?;
    Time::new(hour % 12 + afternoon, minute.parse().ok()?, 0, 0).ok()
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
    (count > 0).then(|| Duration::from_secs(u64::from(count) * seconds))
}

pub fn length(span: Duration) -> String {
    let seconds = span.as_secs();
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chicago() -> TimeZone {
        TimeZone::get("America/Chicago").unwrap()
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn writes_times_for_people_and_folders() {
        let at = at("2026-12-07T14:05:09Z");
        assert_eq!(folder_name(at, &chicago()), "20261207-080509");
        let local = Some(chicago().to_datetime(at));
        assert_eq!(named_at("20261207-080509"), local);
        assert_eq!(named_at("20261207-080509.agent-3.jsonl"), local);
        assert_eq!(named_at("58.log"), None);
        assert_eq!(named_at("my-important-notes.txt"), None);
        assert_eq!(spoken(at, &chicago()), "Mon Dec 7, 8:05 AM");
    }

    #[test]
    fn reads_when_an_app_says_a_limit_resets() {
        let now = at("2026-12-24T14:05:00Z");
        for (text, expected) in [
            ("3am (America/Chicago)", "2026-12-25T09:00:00Z"),
            ("10:30am (America/Chicago)", "2026-12-24T16:30:00Z"),
            ("4:05 PM. Then carry on.", "2026-12-24T22:05:00Z"),
            ("12am", "2026-12-25T06:00:00Z"),
            ("8am", "2026-12-24T14:00:00Z"),
            ("Dec 28th, 2026 4:05 PM", "2026-12-28T22:05:00Z"),
            ("Dec 28 at 10am (America/Chicago)", "2026-12-28T16:00:00Z"),
            ("Jan 2, 10am", "2027-01-02T16:00:00Z"),
        ] {
            assert_eq!(
                read_moment(text, now, &chicago()),
                Some(at(expected)),
                "{text}"
            );
        }
        for text in ["", "soon", "in 5 minutes", "Dec 28", "25:00", "13pm"] {
            assert_eq!(read_moment(text, now, &chicago()), None, "{text}");
        }
    }

    #[test]
    fn writes_lengths_for_people() {
        assert_eq!(length(Duration::from_secs(59)), "59s");
        assert_eq!(length(Duration::from_secs(61)), "1m");
        assert_eq!(length(Duration::from_secs(7260)), "2h 1m");
    }

    #[test]
    fn reads_lengths_people_write() {
        assert_eq!(parse_length("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_length("45m"), Some(Duration::from_secs(45 * 60)));
        assert_eq!(parse_length("3h"), Some(Duration::from_secs(3 * 60 * 60)));
        assert_eq!(
            parse_length("30d"),
            Some(Duration::from_secs(30 * 24 * 60 * 60))
        );
        for wrong in [
            "", "3", "h", "0h", "-1h", "1.5h", "3 h", "3w", "1h 30m", "3é",
        ] {
            assert_eq!(parse_length(wrong), None, "{wrong}");
        }
    }
}
