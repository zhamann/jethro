use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, Offset, TimeZone, Utc, Weekday};
use chrono_tz::Tz;

const DAYS: [(&str, Weekday); 7] = [
    ("Mon", Weekday::Mon),
    ("Tue", Weekday::Tue),
    ("Wed", Weekday::Wed),
    ("Thu", Weekday::Thu),
    ("Fri", Weekday::Fri),
    ("Sat", Weekday::Sat),
    ("Sun", Weekday::Sun),
];
const WEEKS: [&str; 4] = ["first", "second", "third", "fourth"];
const SEARCH_DAYS: i64 = 62;
const SHORTEST_INTERVAL: i64 = 30;

#[derive(Clone, Debug, PartialEq)]
pub enum Schedule {
    Every(Duration),
    Clock {
        days: Vec<Weekday>,
        week: Option<u32>,
        times: Vec<NaiveTime>,
        zone: Tz,
    },
}

pub fn epoch() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

impl Schedule {
    pub fn parse(text: &str, default_zone: Tz) -> Result<Self, String> {
        let wrong = || {
            format!(
                "schedule `{text}` isn't in the form `Mon, Thu 01:00`, `daily 08:00, 20:00`, `first Sun 01:45 Europe/London` or `every 305m`"
            )
        };
        if let Some(rest) = text.strip_prefix("every ") {
            let minutes: i64 = rest
                .strip_suffix('m')
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse().ok())
                .ok_or_else(wrong)?;
            if minutes < SHORTEST_INTERVAL {
                return Err(format!(
                    "`{text}` is more often than every {SHORTEST_INTERVAL} minutes"
                ));
            }
            return Ok(Self::Every(Duration::minutes(minutes)));
        }
        let (days, rest) = days_part(text).ok_or_else(wrong)?;
        let (days, week) = days.map_err(|_| wrong())?;
        let (clock, zone) = match rest.rsplit_once(' ') {
            Some((clock, zone)) if !zone.contains(':') => (clock, Some(zone)),
            _ => (rest, None),
        };
        let mut times = Vec::new();
        for item in clock.split(", ") {
            times.push(time(item).ok_or_else(|| {
                if item.len() == 5 && item.as_bytes()[2] == b':' {
                    format!("unknown time `{item}` in `{text}`")
                } else {
                    wrong()
                }
            })?);
        }
        times.sort();
        times.dedup();
        let zone = match zone {
            Some(name) => name
                .parse::<Tz>()
                .map_err(|_| format!("unknown time zone `{name}` in `{text}`"))?,
            None => default_zone,
        };
        Ok(Self::Clock {
            days,
            week,
            times,
            zone,
        })
    }

    pub fn last_due(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Every(interval) => Some(every_floor(now, *interval)),
            Self::Clock { zone, .. } => {
                let today = now.with_timezone(zone).date_naive();
                (0..SEARCH_DAYS).find_map(|back| {
                    self.occasions(today - Duration::days(back))
                        .into_iter()
                        .filter(|at| *at <= now)
                        .max()
                })
            }
        }
    }

    pub fn next_due(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Every(interval) => Some(every_floor(now, *interval) + *interval),
            Self::Clock { zone, .. } => {
                let today = now.with_timezone(zone).date_naive();
                (0..SEARCH_DAYS).find_map(|ahead| {
                    self.occasions(today + Duration::days(ahead))
                        .into_iter()
                        .filter(|at| *at > now)
                        .min()
                })
            }
        }
    }

    fn occasions(&self, date: NaiveDate) -> Vec<DateTime<Utc>> {
        let Self::Clock {
            days,
            week,
            times,
            zone,
        } = self
        else {
            return Vec::new();
        };
        let in_week = week.is_none_or(|week| (date.day() - 1) / 7 + 1 == week);
        if !days.contains(&date.weekday()) || !in_week {
            return Vec::new();
        }
        times
            .iter()
            .map(|time| wall_clock(*zone, date.and_time(*time)))
            .collect()
    }
}

fn every_floor(now: DateTime<Utc>, interval: Duration) -> DateTime<Utc> {
    let since = (now - epoch()).num_seconds();
    let step = interval.num_seconds();
    epoch() + Duration::seconds(since.div_euclid(step) * step)
}

fn wall_clock(zone: Tz, local: chrono::NaiveDateTime) -> DateTime<Utc> {
    match zone.from_local_datetime(&local) {
        chrono::LocalResult::Single(at) => at.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        chrono::LocalResult::None => {
            let before = zone
                .from_local_datetime(&(local - Duration::hours(3)))
                .earliest()
                .map(|at| at.offset().fix())
                .unwrap_or_else(|| chrono::FixedOffset::east_opt(0).unwrap());
            (local - before).and_utc()
        }
    }
}

type Days = Result<(Vec<Weekday>, Option<u32>), ()>;

fn days_part(text: &str) -> Option<(Days, &str)> {
    if let Some(rest) = text.strip_prefix("daily ") {
        return Some((Ok((DAYS.iter().map(|(_, day)| *day).collect(), None)), rest));
    }
    let (first, rest) = text.split_once(' ')?;
    if let Some(index) = WEEKS.iter().position(|week| *week == first) {
        let (name, rest) = rest.split_once(' ')?;
        let day = weekday(name).ok_or(());
        return Some((day.map(|day| (vec![day], Some(index as u32 + 1))), rest));
    }
    let mut days = Vec::new();
    let mut remaining = text;
    loop {
        let (name, rest) = (remaining.get(..3)?, remaining.get(3..)?);
        if !name.chars().next()?.is_ascii_uppercase() || !name.chars().all(char::is_alphabetic) {
            return None;
        }
        let Some(day) = weekday(name) else {
            return Some((Err(()), rest));
        };
        days.push(day);
        if let Some(rest) = rest.strip_prefix(", ") {
            remaining = rest;
        } else {
            return rest.strip_prefix(' ').map(|rest| (Ok((days, None)), rest));
        }
    }
}

fn weekday(name: &str) -> Option<Weekday> {
    DAYS.iter()
        .find(|(short, _)| *short == name)
        .map(|(_, day)| *day)
}

fn time(text: &str) -> Option<NaiveTime> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 5
        && bytes[2] == b':'
        && [0, 1, 3, 4].iter().all(|i| bytes[*i].is_ascii_digit());
    if !shaped {
        return None;
    }
    NaiveTime::from_hms_opt(text[..2].parse().ok()?, text[3..].parse().ok()?, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::Chicago;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn due(schedule: &str, now: &str) -> (DateTime<Utc>, DateTime<Utc>) {
        let schedule = Schedule::parse(schedule, Chicago).unwrap();
        let now = at(now);
        (
            schedule.last_due(now).unwrap(),
            schedule.next_due(now).unwrap(),
        )
    }

    #[test]
    fn finds_the_latest_and_next_slots() {
        let cases = [
            (
                "daily 08:00, 20:00",
                "2026-12-07T07:59:59-06:00",
                "2026-12-06T20:00:00-06:00",
                "2026-12-07T08:00:00-06:00",
            ),
            (
                "daily 08:00, 20:00",
                "2026-12-07T08:00:00-06:00",
                "2026-12-07T08:00:00-06:00",
                "2026-12-07T20:00:00-06:00",
            ),
            (
                "Mon, Thu 01:00",
                "2026-12-07T08:00:00-06:00",
                "2026-12-07T01:00:00-06:00",
                "2026-12-10T01:00:00-06:00",
            ),
            (
                "first Sun 01:45",
                "2026-12-07T08:00:00-06:00",
                "2026-12-06T01:45:00-06:00",
                "2027-01-03T01:45:00-06:00",
            ),
            (
                "fourth Fri 23:30",
                "2027-02-28T22:00:00-06:00",
                "2027-02-26T23:30:00-06:00",
                "2027-03-26T23:30:00-05:00",
            ),
            (
                "daily 02:30",
                "2026-03-08T03:00:00-05:00",
                "2026-03-07T02:30:00-06:00",
                "2026-03-08T03:30:00-05:00",
            ),
            (
                "daily 01:30",
                "2026-11-01T01:30:00-06:00",
                "2026-11-01T01:30:00-05:00",
                "2026-11-02T01:30:00-06:00",
            ),
            (
                "Sat 02:30",
                "2026-06-15T12:00:00Z",
                "2026-06-13T02:30:00-05:00",
                "2026-06-20T02:30:00-05:00",
            ),
            (
                "every 305m",
                "2026-12-07T08:00:00-06:00",
                "2026-12-07T14:00:00Z",
                "2026-12-07T19:05:00Z",
            ),
            (
                "every 305m",
                "2026-01-01T00:00:00-06:00",
                "2026-01-01T05:05:00Z",
                "2026-01-01T10:10:00Z",
            ),
            (
                "daily 06:00 Europe/London",
                "2026-12-07T08:00:00-06:00",
                "2026-12-07T06:00:00Z",
                "2026-12-08T06:00:00Z",
            ),
        ];
        for (schedule, now, last, next) in cases {
            assert_eq!(
                due(schedule, now),
                (at(last), at(next)),
                "{schedule} at {now}"
            );
        }
    }

    #[test]
    fn rejects_schedules_outside_the_form() {
        for text in [
            "every 29m",
            "Mon 9:00",
            "fifth Mon 01:00",
            "daily 25:00",
            "Mon,Thu 01:00",
            "Mun 01:00",
            "weekly 01:00",
            "Mon 01:00 Mars/Olympus",
            "every m",
            "",
        ] {
            assert!(Schedule::parse(text, Chicago).is_err(), "{text}");
        }
    }

    #[test]
    fn names_what_is_wrong() {
        assert_eq!(
            Schedule::parse("every 29m", Chicago).unwrap_err(),
            "`every 29m` is more often than every 30 minutes"
        );
        assert_eq!(
            Schedule::parse("daily 25:00", Chicago).unwrap_err(),
            "unknown time `25:00` in `daily 25:00`"
        );
    }
}
