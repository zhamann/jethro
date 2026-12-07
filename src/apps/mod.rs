//! Starting Claude Code and Codex, behind one interface. Each app's flags live in its own module.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::App;

mod claude;
mod codex;

pub struct Sandbox {
    pub work: PathBuf,
    pub readable: Vec<PathBuf>,
    pub hidden: Vec<PathBuf>,
}

pub struct Server {
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub const SERVER: &str = "jethro";

/// The arguments that start an agent for one run. The prompt goes on stdin.
pub fn agent(
    app: App,
    model: Option<&str>,
    sandbox: &Sandbox,
    server: &Server,
    label: &str,
) -> Vec<String> {
    match app {
        App::Claude => claude::agent(model, sandbox, server, label),
        App::Codex => codex::agent(model, sandbox, server),
    }
}

pub struct ReviewCall {
    pub args: Vec<String>,
    pub answer: Option<PathBuf>,
}

/// The arguments that start a reviewer in `folder`, which holds the answer schema.
pub fn reviewer(
    app: App,
    model: Option<&str>,
    schema: &Path,
    folder: &Path,
    readable: &[PathBuf],
) -> ReviewCall {
    match app {
        App::Claude => ReviewCall {
            args: claude::reviewer(model, &std::fs::read_to_string(schema).unwrap_or_default()),
            answer: None,
        },
        App::Codex => {
            let (args, answer) = codex::reviewer(model, schema, folder, readable);
            ReviewCall {
                args,
                answer: Some(answer),
            }
        }
    }
}

pub fn review_answer(app: App, stdout: &str, answer: Option<&Path>) -> Option<Value> {
    match app {
        App::Claude => claude::review_answer(stdout),
        App::Codex => codex::review_answer(answer?),
    }
}

/// One tiny request with no tools, to start a usage window.
pub fn ping(app: App) -> Vec<String> {
    match app {
        App::Claude => claude::ping(),
        App::Codex => codex::ping(),
    }
}

/// The arguments that ask the app whether it's signed in, without starting a model.
pub fn status(app: App) -> Vec<String> {
    match app {
        App::Claude => claude::status(),
        App::Codex => codex::status(),
    }
}

pub fn signed_in(app: App, stdout: &str, succeeded: bool) -> bool {
    match app {
        App::Claude => succeeded && claude::signed_in(stdout),
        App::Codex => succeeded,
    }
}

pub fn sign_in(app: App) -> &'static str {
    match app {
        App::Claude => claude::SIGN_IN,
        App::Codex => codex::SIGN_IN,
    }
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

pub fn usage(text: &str) -> Option<Value> {
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find_map(|value| {
            value
                .get("usage")
                .filter(|usage| usage.is_object())
                .cloned()
        })
}

#[derive(Debug, PartialEq)]
pub enum Trouble {
    Limit(Option<String>),
    SignedOut,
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

pub fn trouble(text: &str) -> Option<Trouble> {
    let lower = text.to_lowercase();
    if LIMIT_SIGNS.iter().any(|sign| lower.contains(sign)) {
        return Some(Trouble::Limit(reset(text, &lower)));
    }
    SIGNED_OUT_SIGNS
        .iter()
        .any(|sign| lower.contains(sign))
        .then_some(Trouble::SignedOut)
}

fn reset(text: &str, lower: &str) -> Option<String> {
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub fn sandbox() -> Sandbox {
        Sandbox {
            work: PathBuf::from("/data/runs/brief/1"),
            readable: vec![PathBuf::from("/jobs")],
            hidden: vec![PathBuf::from("/home/u"), PathBuf::from("/data")],
        }
    }

    pub fn server() -> Server {
        Server {
            program: PathBuf::from("/bin/jethro"),
            args: vec!["serve".to_string(), "--run".to_string(), "7".to_string()],
        }
    }

    pub fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
        let at = args.iter().position(|arg| arg == flag).unwrap();
        &args[at + 1]
    }

    #[test]
    fn finds_usage_in_the_last_line_that_has_it() {
        let text =
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":3}}\n{\"type\":\"done\"}\n";
        assert_eq!(usage(text), Some(json!({"input_tokens": 3})));
    }

    #[test]
    fn recognizes_limits_and_lost_sign_ins() {
        assert_eq!(
            trouble("You've hit your limit · resets 3am (America/Chicago)"),
            Some(Trouble::Limit(Some("3am (America/Chicago)".to_string())))
        );
        assert_eq!(
            trouble("Usage limit reached. Try again at 4:05 PM."),
            Some(Trouble::Limit(Some("4:05 PM".to_string())))
        );
        assert_eq!(trouble("Error: Not logged in"), Some(Trouble::SignedOut));
        assert_eq!(trouble("exit code 1"), None);
    }
}
