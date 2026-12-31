use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use context::Context;
use error::{Error, Result};
use jiff::Timestamp;
use jiff::tz::TimeZone;

mod agent;
mod apps;
mod cleanup;
mod cli;
mod context;
mod error;
mod jobs;
mod lock;
mod process;
mod report;
mod runner;
mod schedule;
mod store;
mod system;
mod time;

fn main() -> ExitCode {
    process::listen_for_stop();
    match answer() {
        Ok(text) => {
            let text = text.trim_end();
            if !text.is_empty() {
                let _ = writeln!(std::io::stdout(), "{text}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::from(error.exit_code())
        }
    }
}

fn answer() -> Result<String> {
    match cli::parse(std::env::args_os())? {
        cli::Parsed::Text(text) => Ok(text),
        cli::Parsed::Command(command) => command.run(&context(command.data.as_deref())?),
    }
}

fn context(data: Option<&Path>) -> Result<Context> {
    let home = dirs::home_dir()
        .ok_or_else(|| Error::failed("There's no home folder here."))?
        .canonicalize()?;
    let cwd = std::env::current_dir()?;
    let data = data
        .map(|data| cwd.join(data))
        .or_else(data_of_this_run)
        .or_else(|| Some(dirs::data_dir()?.join("jethro")))
        .ok_or_else(|| Error::failed("There's no data folder here. Name one with --data."))?;
    Ok(Context {
        data,
        home,
        cwd,
        exe: std::env::current_exe()?,
        zone: zone(),
        clock: || Timestamp::constant(Timestamp::now().as_second(), 0),
        environment: std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect(),
    })
}

fn data_of_this_run() -> Option<PathBuf> {
    let run = PathBuf::from(std::env::var_os("JETHRO_RUN")?);
    let runs = run.parent()?.parent()?;
    runs.ends_with("runs")
        .then(|| runs.parent())?
        .map(Path::to_path_buf)
}

fn zone() -> TimeZone {
    let named = std::env::var("TZ").ok();
    let linked = || {
        let target = std::fs::read_link("/etc/localtime").ok()?;
        let (_, zone) = target.to_str()?.split_once("zoneinfo/")?;
        TimeZone::get(zone).ok()
    };
    named
        .and_then(|zone| TimeZone::get(&zone).ok())
        .or_else(linked)
        .unwrap_or_else(TimeZone::system)
}
