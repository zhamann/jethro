use std::path::{Path, PathBuf};

use clap::ValueEnum;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::Value;

use crate::error::Error;
use crate::store::Tokens;
use crate::time;

mod claude;
mod codex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum App {
    Claude,
    Codex,
}

pub struct Start<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub web: bool,
    pub session: Session<'a>,
    pub sandbox: &'a Sandbox,
}

pub enum Session<'a> {
    Single,
    New,
    Continued(&'a str),
}

pub struct Sandbox {
    pub work: PathBuf,
    pub readable: Vec<PathBuf>,
    pub hidden: Vec<PathBuf>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub answer: Option<String>,
    pub complaint: Option<String>,
    pub conversation: Option<String>,
    pub model: Option<String>,
    pub tokens: Tokens,
    pub limit_resets: Option<Timestamp>,
}

pub struct Facts {
    pub name: &'static str,
    pub title: &'static str,
    pub arguments: fn(&Start) -> Vec<String>,
    pub read: fn(&str) -> Reply,
    sign_in: &'static str,
}

impl App {
    pub fn facts(self) -> &'static Facts {
        match self {
            Self::Claude => &claude::FACTS,
            Self::Codex => &codex::FACTS,
        }
    }
}

impl Facts {
    pub fn explain(
        &self,
        complaint: &str,
        resets: Option<Timestamp>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Error {
        let title = self.title;
        let lower = complaint.to_lowercase();
        let says = |signs: &[&str]| signs.iter().any(|sign| lower.contains(sign));
        let hit_its_limit = lower
            .split_once("hit your ")
            .is_some_and(|(_, rest)| rest.contains("limit"));
        if resets.is_some() || hit_its_limit || says(&LIMIT_SIGNS) {
            let resets = resets.or_else(|| said_reset(complaint, now, zone));
            let message = match resets {
                Some(at) => format!(
                    "{title} hit its usage limit, which resets {}.",
                    time::spoken(at, zone)
                ),
                None => format!("{title} hit its usage limit."),
            };
            return Error::UsageLimit { message, resets };
        }
        if says(&SIGNED_OUT_SIGNS) {
            return Error::failed(format!("{title} is signed out. Run `{}`.", self.sign_in));
        }
        let words: Vec<&str> = complaint.split_whitespace().collect();
        let short: String = words.join(" ").chars().take(300).collect();
        Error::failed(format!("{title} failed: {short}"))
    }
}

const LIMIT_SIGNS: [&str; 4] = [
    "usage limit",
    "limit reached",
    "limit will reset",
    "included usage is exhausted",
];
const SIGNED_OUT_SIGNS: [&str; 7] = [
    "not logged in",
    "please run /login",
    "log in again",
    "token has expired",
    "token expired",
    "invalid refresh token",
    "401 unauthorized",
];

fn said_reset(text: &str, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let lower = text.to_lowercase();
    ["try again at ", "resets at ", "reset at ", "resets "]
        .iter()
        .find_map(|lead| lower.rsplit_once(lead))
        .and_then(|(_, when)| time::read_moment(when, now, zone))
}

fn events(transcript: &str) -> impl Iterator<Item = Value> {
    let lines = transcript.lines();
    lines.filter_map(|line| serde_json::from_str(line).ok())
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn flag(name: &str, value: Option<&str>) -> Vec<String> {
    value.map_or_else(Vec::new, |value| words(&[name, value]))
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sandbox() -> Sandbox {
        Sandbox {
            work: PathBuf::from("/data/runs/brief/1"),
            readable: vec![PathBuf::from("/jobs")],
            hidden: vec![PathBuf::from("/home/u"), PathBuf::from("/data")],
        }
    }

    pub fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
        let at = args.iter().position(|arg| arg == flag).unwrap();
        &args[at + 1]
    }

    #[test]
    fn explains_limits_and_lost_sign_ins() {
        let zone = &TimeZone::get("America/Chicago").unwrap();
        let now = "2026-12-24T14:05:00Z".parse().unwrap();
        let explain = |app: App, text: &str| app.facts().explain(text, None, now, zone);
        let limit = |message: &str, resets: &str| Error::UsageLimit {
            message: message.to_string(),
            resets: resets.parse().ok(),
        };
        for text in ["limit", "session limit", "weekly limit"] {
            assert_eq!(
                explain(
                    App::Claude,
                    &format!("You've hit your {text} · resets 3am (America/Chicago)")
                ),
                limit(
                    "Claude Code hit its usage limit, which resets Fri Dec 25, 3:00 AM.",
                    "2026-12-25T09:00:00Z"
                )
            );
        }
        assert_eq!(
            explain(App::Codex, "Usage limit reached. Try again at 4:05 PM."),
            limit(
                "Codex hit its usage limit, which resets Thu Dec 24, 4:05 PM.",
                "2026-12-24T22:05:00Z"
            )
        );
        assert_eq!(
            explain(App::Codex, "You've hit your usage limit."),
            limit("Codex hit its usage limit.", "")
        );
        assert_eq!(
            App::Claude
                .facts()
                .explain("", "2026-12-28T16:00:00Z".parse().ok(), now, zone),
            limit(
                "Claude Code hit its usage limit, which resets Mon Dec 28, 10:00 AM.",
                "2026-12-28T16:00:00Z"
            )
        );
        assert_eq!(
            explain(App::Codex, "Error: Not logged in"),
            Error::failed("Codex is signed out. Run `codex login`.")
        );
        assert_eq!(
            explain(App::Claude, "no such\nmodel"),
            Error::failed("Claude Code failed: no such model")
        );
    }
}
