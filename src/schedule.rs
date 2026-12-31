use std::str::FromStr;

use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

const DAYS: [(&str, Weekday); 7] = [
    ("Mon", Weekday::Monday),
    ("Tue", Weekday::Tuesday),
    ("Wed", Weekday::Wednesday),
    ("Thu", Weekday::Thursday),
    ("Fri", Weekday::Friday),
    ("Sat", Weekday::Saturday),
    ("Sun", Weekday::Sunday),
];
const WEEKS: [(&str, i8); 4] = [("first", 1), ("second", 2), ("third", 3), ("fourth", 4)];
const LONGEST_WAIT_DAYS: i32 = 62;
const LONGEST_INTERVAL_MINUTES: i64 = 60 * 24 * 365;
const START_OF_2026: i64 = 1_767_225_600;

#[derive(Debug)]
pub enum Schedule {
    Every { minutes: i64 },
    Clock { days: Days, times: Vec<Time> },
}

#[derive(Debug)]
pub enum Days {
    Weekly(Vec<Weekday>),
    Monthly { week: i8, day: Weekday },
}

impl FromStr for Schedule {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let wrong = || {
            format!(
                "schedule `{text}` isn't in the form `Mon, Thu 01:00`, `daily 08:00, 20:00`, `first Sun 01:45` or `every 305m`"
            )
        };
        if let Some(interval) = text.strip_prefix("every ") {
            let minutes = interval
                .strip_suffix('m')
                .and_then(number)
                .filter(|minutes| (1..=LONGEST_INTERVAL_MINUTES).contains(minutes))
                .ok_or_else(wrong)?;
            return Ok(Self::Every { minutes });
        }
        let (days, clock) = days_and_clock(text).ok_or_else(wrong)?;
        let misread = |item: &str| match item.as_bytes() {
            [_, _, b':', _, _] => format!("unknown time `{item}` in `{text}`"),
            _ => wrong(),
        };
        let times = clock
            .split(", ")
            .map(|item| time(item).ok_or_else(|| misread(item)))
            .collect::<Result<_, _>>()?;
        Ok(Self::Clock { days, times })
    }
}

impl Schedule {
    pub fn last_due(&self, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let due = self.due_around(now, zone).into_iter();
        due.filter(|at| *at <= now).max()
    }

    pub fn next_due(&self, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let due = self.due_around(now, zone).into_iter();
        due.filter(|at| *at > now).min()
    }

    fn due_around(&self, now: Timestamp, zone: &TimeZone) -> Vec<Timestamp> {
        match self {
            Self::Every { minutes } => {
                let step = minutes * 60;
                let last = now.as_second() - (now.as_second() - START_OF_2026).rem_euclid(step);
                [last, last + step]
                    .into_iter()
                    .filter_map(|at| Timestamp::from_second(at).ok())
                    .collect()
            }
            Self::Clock { days, times } => {
                let today = zone.to_datetime(now).date();
                (-LONGEST_WAIT_DAYS..=LONGEST_WAIT_DAYS)
                    .filter_map(|away| today.checked_add(away.days()).ok())
                    .filter(|date| days.include(*date))
                    .flat_map(|date| times.iter().map(move |time| date.to_datetime(*time)))
                    .filter_map(|local| zone.to_timestamp(local).ok())
                    .collect()
            }
        }
    }
}

impl Days {
    fn include(&self, date: Date) -> bool {
        match self {
            Self::Weekly(days) => days.contains(&date.weekday()),
            Self::Monthly { week, day } => {
                date.weekday() == *day && (date.day() - 1) / 7 + 1 == *week
            }
        }
    }
}

fn days_and_clock(text: &str) -> Option<(Days, &str)> {
    let (before_colon, _) = text.split_once(':')?;
    let (days, _) = before_colon.rsplit_once(' ')?;
    let clock = text.strip_prefix(days)?.strip_prefix(' ')?;
    if days == "daily" {
        return Some((Days::Weekly(DAYS.map(|(_, day)| day).to_vec()), clock));
    }
    if let Some((week, day)) = days.split_once(' ')
        && let Some(week) = named(&WEEKS, week)
    {
        let day = named(&DAYS, day)?;
        return Some((Days::Monthly { week, day }, clock));
    }
    let days = days.split(", ").map(|day| named(&DAYS, day));
    Some((Days::Weekly(days.collect::<Option<_>>()?), clock))
}

fn named<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    let (_, value) = table.iter().find(|(known, _)| *known == name)?;
    Some(*value)
}

fn time(text: &str) -> Option<Time> {
    let (hour, minute) = text.split_once(':')?;
    let two_digits = |part: &str| number(part).filter(|_| part.len() == 2);
    Time::new(two_digits(hour)?, two_digits(minute)?, 0, 0).ok()
}

fn number<T: FromStr>(digits: &str) -> Option<T> {
    let only_digits = digits.bytes().all(|byte| byte.is_ascii_digit());
    digits.parse().ok().filter(|_| only_digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn due(schedule: &str, now: &str) -> (Timestamp, Timestamp) {
        let schedule: Schedule = schedule.parse().unwrap();
        let (now, zone) = (at(now), TimeZone::get("America/Chicago").unwrap());
        (
            schedule.last_due(now, &zone).unwrap(),
            schedule.next_due(now, &zone).unwrap(),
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
            "every 0m",
            "every +5m",
            "Mon 9:00",
            "Mon 1:023",
            "fifth Mon 01:00",
            "daily 25:00",
            "Mon,Thu 01:00",
            "Mun 01:00",
            "weekly 01:00",
            "Mon 01:00 Europe/London",
            "every m",
            "",
        ] {
            assert!(text.parse::<Schedule>().is_err(), "{text}");
        }
    }

    #[test]
    fn names_what_is_wrong() {
        assert_eq!(
            "daily 25:00".parse::<Schedule>().unwrap_err(),
            "unknown time `25:00` in `daily 25:00`"
        );
    }
}
