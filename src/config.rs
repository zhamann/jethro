use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Duration;
use chrono_tz::Tz;
use serde::Deserialize;

use crate::context::expand;
use crate::error::{Error, Result};
use crate::span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum App {
    Claude,
    Codex,
}

impl App {
    pub const ALL: [App; 2] = [App::Claude, App::Codex];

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

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|app| app.name() == text)
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppSettings {
    pub model: Option<String>,
    pub review_model: Option<String>,
    pub at_once: u32,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub timezone: Tz,
    pub skills: Vec<PathBuf>,
    pub path: Vec<PathBuf>,
    pub read: Vec<PathBuf>,
    pub keep_env: Vec<String>,
    pub keep_runs: Duration,
    pub apps: BTreeMap<App, AppSettings>,
    pub review_app: App,
    pub review_rounds: u32,
    pub run_limit: Duration,
    pub prepare_limit: Duration,
    pub command_limit: Duration,
}

impl Config {
    pub fn app(&self, app: App) -> AppSettings {
        self.apps.get(&app).cloned().unwrap_or(AppSettings {
            at_once: 1,
            ..AppSettings::default()
        })
    }

    pub fn load(path: &Path, system_zone: Tz, home: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        Self::parse(&text, system_zone, home)
            .map_err(|message| Error::failed(format!("{}: {message}", path.display())))
    }

    pub fn parse(text: &str, system_zone: Tz, home: &Path) -> std::result::Result<Self, String> {
        let raw: RawConfig = toml::from_str(text).map_err(|error| error.message().to_string())?;
        let timezone = match raw.timezone {
            Some(name) => name
                .parse::<Tz>()
                .map_err(|_| format!("unknown timezone `{name}`"))?,
            None => system_zone,
        };
        let mut apps = BTreeMap::new();
        for (name, settings) in raw.apps {
            let app = App::parse(&name).ok_or_else(|| {
                format!("[apps.{name}] isn't an app Jethro runs; use claude or codex")
            })?;
            if settings.at_once == Some(0) {
                return Err(format!("[apps.{name}] at_once must be at least 1"));
            }
            apps.insert(
                app,
                AppSettings {
                    model: settings.model,
                    review_model: settings.review_model,
                    at_once: settings.at_once.unwrap_or(1),
                },
            );
        }
        let review_app = match raw.review.app {
            Some(name) => App::parse(&name)
                .ok_or_else(|| format!("[review] app `{name}` isn't claude or codex"))?,
            None => App::Claude,
        };
        let review_rounds = raw.review.rounds.unwrap_or(6);
        if review_rounds == 0 {
            return Err("[review] rounds must be at least 1".to_string());
        }
        let span =
            |value: Option<String>, default: &str| span::parse(value.as_deref().unwrap_or(default));
        let paths = |items: Option<Vec<String>>, default: &[&str]| -> Vec<PathBuf> {
            items
                .unwrap_or_else(|| default.iter().map(|item| item.to_string()).collect())
                .iter()
                .map(|item| expand(home, item))
                .collect()
        };
        Ok(Self {
            timezone,
            skills: paths(raw.skills, &["~/.agents/skills"]),
            path: paths(raw.path, DEFAULT_PATH),
            read: paths(raw.read, DEFAULT_READ),
            keep_env: raw.keep_env.unwrap_or_default(),
            keep_runs: span(raw.keep_runs, "30d")?,
            apps,
            review_app,
            review_rounds,
            run_limit: span(raw.limits.run, "4h")?,
            prepare_limit: span(raw.limits.prepare, "30m")?,
            command_limit: span(raw.limits.command, "30m")?,
        })
    }
}

#[cfg(target_os = "macos")]
const DEFAULT_PATH: &[&str] = &[
    "~/.local/bin",
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];
#[cfg(not(target_os = "macos"))]
const DEFAULT_PATH: &[&str] = &[
    "~/.local/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];

#[cfg(target_os = "macos")]
const DEFAULT_READ: &[&str] = &[
    "/opt/homebrew",
    "/usr/local",
    "/Library/Developer/CommandLineTools",
];
#[cfg(not(target_os = "macos"))]
const DEFAULT_READ: &[&str] = &["/usr/local", "/opt"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    timezone: Option<String>,
    skills: Option<Vec<String>>,
    path: Option<Vec<String>>,
    read: Option<Vec<String>>,
    keep_env: Option<Vec<String>>,
    keep_runs: Option<String>,
    #[serde(default)]
    apps: BTreeMap<String, RawApp>,
    #[serde(default)]
    review: RawReview,
    #[serde(default)]
    limits: RawLimits,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawApp {
    model: Option<String>,
    review_model: Option<String>,
    at_once: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawReview {
    app: Option<String>,
    rounds: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    run: Option<String>,
    prepare: Option<String>,
    command: Option<String>,
}

pub const TEMPLATE: &str = r#"# Jethro's settings. Every line is optional; these are the defaults.

# timezone = "America/Chicago"       # for schedules that don't name one; defaults to the system's
# skills = ["~/.agents/skills"]      # where a job's `skills` are found, each as NAME/SKILL.md
# keep_env = ["SSH_AUTH_SOCK"]       # passed to runs; every other variable is dropped
# keep_runs = "30d"

# [apps.claude]
# model = "..."                      # the app's default when unset
# review_model = "..."
# at_once = 1                        # runs on this app at the same time

# [apps.codex]
# at_once = 1

# [review]
# app = "claude"
# rounds = 6

# [limits]
# run = "4h"
# prepare = "30m"
# command = "30m"
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::Chicago;

    fn parse(text: &str) -> std::result::Result<Config, String> {
        Config::parse(text, Chicago, Path::new("/u/sam"))
    }

    #[test]
    fn fills_in_defaults() {
        let config = parse("").unwrap();
        assert_eq!(config.timezone, Chicago);
        assert_eq!(config.skills, [PathBuf::from("/u/sam/.agents/skills")]);
        assert_eq!(config.run_limit, Duration::hours(4));
        assert_eq!(config.keep_runs, Duration::days(30));
        assert_eq!(config.review_app, App::Claude);
        assert_eq!(config.review_rounds, 6);
        assert_eq!(config.app(App::Codex).at_once, 1);
        assert!(parse(TEMPLATE).is_ok());
    }

    #[test]
    fn reads_every_setting() {
        let config = parse(
            r#"
timezone = "Europe/London"
skills = ["~/skills"]
keep_env = ["SSH_AUTH_SOCK"]
[apps.codex]
model = "gpt"
at_once = 2
[review]
app = "codex"
rounds = 3
[limits]
run = "2h"
"#,
        )
        .unwrap();
        assert_eq!(config.timezone, chrono_tz::Europe::London);
        assert_eq!(config.skills, [PathBuf::from("/u/sam/skills")]);
        assert_eq!(config.app(App::Codex).model.as_deref(), Some("gpt"));
        assert_eq!(config.app(App::Codex).at_once, 2);
        assert_eq!(config.review_app, App::Codex);
        assert_eq!(config.run_limit, Duration::hours(2));
    }

    #[test]
    fn refuses_what_it_doesnt_know() {
        for bad in [
            "colour = 1",
            "timezone = \"Mars/Olympus\"",
            "[apps.gemini]",
            "[apps.claude]\nat_once = 0",
            "[review]\napp = \"gemini\"",
            "[limits]\nrun = \"4 hours\"",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
