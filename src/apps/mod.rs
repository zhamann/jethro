use std::path::{Path, PathBuf};

use clap::ValueEnum;

use crate::error::Error;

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
    pub conversation: Option<String>,
    pub model: Option<String>,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub complaint: Option<String>,
}

impl App {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    pub fn arguments(self, start: &Start) -> Vec<String> {
        match self {
            Self::Claude => claude::arguments(start),
            Self::Codex => codex::arguments(start),
        }
    }

    pub fn read(self, transcript: &str) -> Reply {
        match self {
            Self::Claude => claude::read(transcript),
            Self::Codex => codex::read(transcript),
        }
    }

    pub fn explain(self, complaint: &str) -> Error {
        let title = self.title();
        let lower = complaint.to_lowercase();
        let says = |signs: &[&str]| signs.iter().any(|sign| lower.contains(sign));
        if says(&LIMIT_SIGNS) {
            return Error::UsageLimit(match reset(complaint) {
                Some(when) => format!("{title} hit its usage limit, which resets {when}."),
                None => format!("{title} hit its usage limit."),
            });
        }
        if says(&SIGNED_OUT_SIGNS) {
            let sign_in = match self {
                Self::Claude => claude::SIGN_IN,
                Self::Codex => codex::SIGN_IN,
            };
            return Error::failed(format!("{title} is signed out. Run `{sign_in}`."));
        }
        let words: Vec<&str> = complaint.split_whitespace().collect();
        let short: String = words.join(" ").chars().take(300).collect();
        Error::failed(format!("{title} failed: {short}"))
    }
}

const LIMIT_SIGNS: [&str; 6] = [
    "hit your limit",
    "hit your usage limit",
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

fn reset(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    ["try again at ", "resets at ", "reset at ", "resets "]
        .iter()
        .find_map(|lead| lower.rfind(lead).map(|at| at + lead.len()))
        .map(|start| {
            text[start..]
                .chars()
                .take_while(|c| !matches!(c, '.' | '\n' | '"' | '}'))
                .take(40)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|when| !when.is_empty())
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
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
        let limit = |text: &str| Error::UsageLimit(text.to_string());
        assert_eq!(
            App::Claude.explain("You've hit your limit · resets 3am (America/Chicago)"),
            limit("Claude Code hit its usage limit, which resets 3am (America/Chicago).")
        );
        assert_eq!(
            App::Codex.explain("Usage limit reached. Try again at 4:05 PM."),
            limit("Codex hit its usage limit, which resets 4:05 PM.")
        );
        assert_eq!(
            App::Codex.explain("Error: Not logged in"),
            Error::failed("Codex is signed out. Run `codex login`.")
        );
        assert_eq!(
            App::Claude.explain("no such\nmodel"),
            Error::failed("Claude Code failed: no such model")
        );
    }
}
