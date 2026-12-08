use std::ffi::OsString;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Arg, ArgMatches, value_parser};
use serde_json::Value;

use crate::command::{Command, Handler};
use crate::context::Context;
use crate::error::{Error, Result, sentence};
use crate::{registry, suggest};

const ABOUT: &str = "Jethro runs scheduled AI agent jobs on this computer. Each job is an AUTOMATION.md in a registered jobs folder. Find a command with `jethro search \"<task>\"`, read its fields with `jethro schema <command>`, then run it. Results are JSON on stdout; errors are one sentence on stderr.";

#[derive(Clone, Copy)]
pub enum Layout {
    Pretty,
    Compact,
}

impl Layout {
    fn write(self, value: &Value) -> String {
        match self {
            Self::Pretty => serde_json::to_string_pretty(value),
            Self::Compact => serde_json::to_string(value),
        }
        .unwrap_or_default()
    }
}

pub struct Outcome {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

impl Outcome {
    fn printed(value: &Value, layout: Layout) -> Self {
        Self {
            stdout: if value.is_null() {
                String::new()
            } else if let Value::String(text) = value {
                format!("{}\n", text.trim_end())
            } else {
                format!("{}\n", layout.write(value))
            },
            stderr: String::new(),
            code: 0,
        }
    }

    fn failed(error: &Error) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("{}\n", error.message()),
            code: error.exit_code(),
        }
    }
}

pub fn run<I, T>(
    args: I,
    layout: Layout,
    context: impl FnOnce(Option<PathBuf>) -> Result<Context>,
) -> Outcome
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let commands = registry::commands();
    let matches = match tree(&commands).try_get_matches_from(&args) {
        Ok(matches) => matches,
        Err(error) => return refused(&commands, &args, &error),
    };
    let data = matches.get_one::<PathBuf>("data").cloned();
    let (name, leaf) = leaf(&matches);
    let Some(command) = commands.iter().find(|command| command.name == name) else {
        return Outcome::failed(&Error::usage(suggest::unknown(&commands, &name)));
    };
    let input = command.input(leaf);
    let result = match &command.handler {
        Handler::Catalog(handler) => handler(&commands, &input),
        Handler::Run(handler) => context(data).and_then(|context| handler(&context, &input)),
    };
    match result {
        Ok(value) => Outcome::printed(&value, layout),
        Err(error) => Outcome::failed(&error),
    }
}

pub fn tree(commands: &[Command]) -> clap::Command {
    let mut root = clap::Command::new("jethro")
        .about(ABOUT)
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .disable_help_subcommand(true)
        .arg(
            Arg::new("data")
                .long("data")
                .global(true)
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .help(
                    "Jethro's data folder. Without it, JETHRO_DATA, then the platform data folder.",
                ),
        );
    let mut groups: Vec<(&str, Vec<(&str, &Command)>)> = Vec::new();
    for command in commands {
        if let Some((group, verb)) = command.name.split_once(' ') {
            match groups.iter_mut().find(|(name, _)| *name == group) {
                Some((_, members)) => members.push((verb, command)),
                None => groups.push((group, vec![(verb, command)])),
            }
        }
    }
    for command in commands
        .iter()
        .filter(|command| !command.name.contains(' '))
    {
        if !groups.iter().any(|(group, _)| *group == command.name) {
            root = root.subcommand(command.clap(&command.name));
        }
    }
    for (group, members) in groups {
        let verbs: Vec<&str> = members.iter().map(|(verb, _)| *verb).collect();
        let parent = clap::Command::new(group.to_string())
            .about(format!("Work with {group}: {}.", verbs.join(", ")))
            .subcommand_required(true)
            .arg_required_else_help(true)
            .disable_help_subcommand(true);
        root = root.subcommand(members.iter().fold(parent, |parent, (verb, command)| {
            parent.subcommand(command.clap(verb))
        }));
    }
    root
}

fn leaf(matches: &ArgMatches) -> (String, &ArgMatches) {
    let mut words = Vec::new();
    let mut current = matches;
    while let Some((name, next)) = current.subcommand() {
        words.push(name);
        current = next;
    }
    (words.join(" "), current)
}

fn refused(commands: &[Command], args: &[OsString], error: &clap::Error) -> Outcome {
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => Outcome {
            stdout: error.to_string(),
            stderr: String::new(),
            code: 0,
        },
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => Outcome {
            stdout: String::new(),
            stderr: error.to_string(),
            code: 2,
        },
        ErrorKind::InvalidSubcommand => {
            Outcome::failed(&Error::usage(suggest::unknown(commands, &typed(args))))
        }
        _ => Outcome::failed(&Error::usage(usage_sentence(error))),
    }
}

fn typed(args: &[OsString]) -> String {
    let mut words = Vec::new();
    let mut rest = args.iter().skip(1).map(|arg| arg.to_string_lossy());
    while let Some(arg) = rest.next() {
        if arg == "--data" {
            rest.next();
        } else if arg.starts_with('-') || words.len() == 2 {
            break;
        } else {
            words.push(arg.into_owned());
        }
    }
    words.join(" ")
}

fn usage_sentence(error: &clap::Error) -> String {
    let rendered = error.to_string();
    let first = rendered.split("\n\n").next().unwrap_or_default();
    let flat = first
        .trim_start_matches("error:")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!("{} See --help.", sentence(&flat))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(args: &[&str]) -> Outcome {
        let mut full = vec!["jethro"];
        full.extend(args);
        run(full, Layout::Compact, |_| {
            unreachable!("catalog commands need no context")
        })
    }

    #[test]
    fn catalog_commands_need_no_data_folder() {
        let found = catalog(&["search", "switch", "a", "job", "on"]);
        assert_eq!(found.code, 0, "{}", found.stderr);
        assert!(found.stdout.contains("\"live\""));
        assert_eq!(catalog(&["schema", "live"]).code, 0);
    }

    #[test]
    fn usage_errors_are_one_sentence_with_exit_code_two() {
        for (args, start) in [
            (
                &["lsit"][..],
                "\"lsit\" isn't a jethro command. Closest: list",
            ),
            (
                &["live"][..],
                "The following required arguments were not provided",
            ),
        ] {
            let outcome = catalog(args);
            assert_eq!(outcome.code, 2, "{args:?}");
            assert!(outcome.stderr.starts_with(start), "{}", outcome.stderr);
            assert_eq!(outcome.stderr.lines().count(), 1, "{}", outcome.stderr);
        }
    }

    #[test]
    fn help_goes_to_stdout() {
        let outcome = catalog(&["--help"]);
        assert_eq!(outcome.code, 0);
        assert!(outcome.stdout.contains("jethro search"));
    }

    #[test]
    fn reads_the_typed_command_from_the_arguments() {
        let args = ["jethro", "--data", "x", "secrt", "st", "--x"].map(OsString::from);
        assert_eq!(typed(&args), "secrt st");
    }
}
