use chrono::{
    DateTime, Datelike, Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, NaiveTime,
    Offset, SecondsFormat, TimeZone, Utc,
};
use chrono_tz::Tz;

const FOLDER_NAME: &str = "%Y%m%d-%H%M%S";
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const JUST_PASSED: Duration = Duration::minutes(10);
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

pub fn wall_clock(zone: Tz, local: NaiveDateTime) -> DateTime<Utc> {
    match zone.from_local_datetime(&local) {
        LocalResult::Single(at) => at.with_timezone(&Utc),
        LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        LocalResult::None => {
            let before = zone
                .from_local_datetime(&(local - Duration::hours(3)))
                .earliest()
                .map(|at| at.offset().fix())
                .unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
            (local - before).and_utc()
        }
    }
}

pub fn read_moment(text: &str, now: DateTime<Utc>, zone: Tz) -> Option<DateTime<Utc>> {
    let text = text
        .to_lowercase()
        .replace(" am", "am")
        .replace(" pm", "pm");
    let (mut month, mut day, mut year, mut time) = (None, None, None, None);
    for word in text.split([' ', ',']).filter(|word| !word.is_empty()) {
        if let Some(index) = MONTHS.iter().position(|name| word.starts_with(name)) {
            month = u32::try_from(index + 1).ok();
        } else if let Some(found) = clock_time(word.trim_end_matches('.')) {
            time = Some(found);
            break;
        } else if let Ok(number) = word
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse::<u32>()
        {
            if number > 31 {
                year = i32::try_from(number).ok();
            } else {
                day = Some(number);
            }
        } else if word != "at" {
            return None;
        }
    }
    let time = time?;
    let today = now.with_timezone(&zone).date_naive();
    let on = |date: NaiveDate| wall_clock(zone, date.and_time(time));
    let has_passed = |at: DateTime<Utc>| at < now - JUST_PASSED;
    let (Some(month), Some(day)) = (month, day) else {
        let at = on(today);
        return Some(if has_passed(at) {
            on(today.succ_opt()?)
        } else {
            at
        });
    };
    if let Some(year) = year {
        return Some(on(NaiveDate::from_ymd_opt(year, month, day)?));
    }
    let at = on(NaiveDate::from_ymd_opt(today.year(), month, day)?);
    if has_passed(at) {
        return Some(on(NaiveDate::from_ymd_opt(today.year() + 1, month, day)?));
    }
    Some(at)
}

fn clock_time(word: &str) -> Option<NaiveTime> {
    let (clock, afternoon) = match word.strip_suffix("am") {
        Some(clock) => (clock, 0),
        None => (word.strip_suffix("pm")?, 12),
    };
    let (hour, minute) = clock.split_once(':').unwrap_or((clock, "0"));
    let hour: u32 = hour.parse().ok().filter(|hour| (1..=12).contains(hour))?;
    NaiveTime::from_hms_opt(hour % 12 + afternoon, minute.parse().ok()?, 0)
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
    fn reads_when_an_app_says_a_limit_resets() {
        let zone = chrono_tz::America::Chicago;
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 14, 5, 0).unwrap();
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
            assert_eq!(read_moment(text, now, zone), parse(expected), "{text}");
        }
        for text in ["", "soon", "in 5 minutes", "Dec 28", "25:00", "13pm"] {
            assert_eq!(read_moment(text, now, zone), None, "{text}");
        }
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
