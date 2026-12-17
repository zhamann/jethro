use std::ffi::OsString;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Parser, Subcommand};

use crate::context::Context;
use crate::error::{Error, Result, sentence};
use crate::{agent, report, runner, system};

#[derive(Parser)]
#[command(
    name = "jethro",
    version,
    about = "Cron for AI agents.",
    disable_help_subcommand = true
)]
pub struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "DIR",
        help = "Keep runs and logs here instead of the usual data folder"
    )]
    pub data: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Turn the schedule on, using the jobs.toml at PATH")]
    Install {
        #[arg(help = "Your jobs.toml")]
        path: PathBuf,
        #[arg(
            long,
            value_name = "Nm",
            default_value = "5m",
            value_parser = minutes,
            help = "How often to check for due jobs, in minutes that divide evenly into an hour"
        )]
        every: u32,
    },
    #[command(about = "Turn the schedule off and end any running job")]
    Uninstall,
    #[command(about = "Run one job now, in your terminal")]
    Run {
        #[arg(help = "The job's name in jobs.toml")]
        name: String,
    },
    #[command(about = "Show the schedule and each job's last result and next run")]
    Status,
    #[command(about = "Show a job's latest runs: results, time taken, tokens used, files and logs")]
    History {
        #[arg(help = "The job's name in jobs.toml")]
        name: String,
    },
    #[command(about = "Show the tokens each job's agents used")]
    Usage {
        #[arg(
            long,
            value_name = "N",
            default_value = "7",
            value_parser = clap::value_parser!(u32).range(1..=3650),
            help = "How many days back to count"
        )]
        days: u32,
    },
    #[command(about = "Start a sandboxed agent from a job's script and print its answer")]
    Agent(agent::Call),
    #[command(hide = true)]
    Tick,
}

pub enum Parsed {
    Command(Cli),
    Text(String),
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Parsed> {
    match Cli::try_parse_from(args) {
        Ok(cli) => Ok(Parsed::Command(cli)),
        Err(error) => match error.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                Ok(Parsed::Text(error.to_string()))
            }
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                Err(Error::usage("Name a command. `jethro --help` lists them."))
            }
            _ => Err(Error::Usage(one_sentence(&error.to_string()))),
        },
    }
}

impl Cli {
    pub fn run(&self, context: &Context) -> Result<String> {
        match &self.command {
            Command::Install { path, every } => system::install(context, path, *every),
            Command::Uninstall => system::uninstall(context),
            Command::Run { name } => runner::run(context, name).map(|()| String::new()),
            Command::Status => report::status(context),
            Command::History { name } => report::history(context, name),
            Command::Usage { days } => report::usage(context, *days),
            Command::Agent(call) => agent::call(context, call),
            Command::Tick => runner::tick(context).map(|()| String::new()),
        }
    }
}

fn minutes(text: &str) -> std::result::Result<u32, String> {
    text.strip_suffix('m')
        .and_then(|digits| digits.parse().ok())
        .filter(|minutes: &u32| *minutes > 0 && 60u32.is_multiple_of(*minutes))
        .ok_or_else(|| "it has to divide evenly into an hour, like 5m or 15m".to_string())
}

fn one_sentence(complaint: &str) -> String {
    let words: Vec<&str> = complaint
        .lines()
        .take_while(|line| !line.starts_with("Usage:") && !line.starts_with("For more"))
        .flat_map(str::split_whitespace)
        .collect();
    sentence(words.join(" ").trim_start_matches("error: "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complaint(args: &[&str]) -> String {
        let args = ["jethro"].iter().chain(args).map(OsString::from);
        parse(args).err().unwrap().to_string()
    }

    #[test]
    fn says_what_is_wrong_in_a_sentence() {
        assert_eq!(
            complaint(&[]),
            "Name a command. `jethro --help` lists them."
        );
        assert_eq!(
            complaint(&["install"]),
            "The following required arguments were not provided: <PATH>."
        );
        assert!(complaint(&["statsu"]).contains("'status'"));
        for every in ["7m", "0m", "5", "120m"] {
            assert!(complaint(&["install", "x", "--every", every]).contains("evenly"));
        }
    }
}
