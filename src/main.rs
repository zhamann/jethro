use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let layout = if std::io::stdout().is_terminal() {
        jethro::Layout::Pretty
    } else {
        jethro::Layout::Compact
    };
    let outcome = jethro::run(std::env::args_os(), layout, context);
    let _ = std::io::stdout().write_all(outcome.stdout.as_bytes());
    let _ = std::io::stderr().write_all(outcome.stderr.as_bytes());
    ExitCode::from(u8::try_from(outcome.code).unwrap_or(1))
}

fn context(data: Option<PathBuf>) -> Result<jethro::Context, jethro::Error> {
    let home = dirs::home_dir()
        .ok_or_else(|| jethro::Error::failed("There's no home folder on this system."))?;
    let data = match data {
        Some(data) => data,
        None => match std::env::var_os("JETHRO_DATA").filter(|path| !path.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => dirs::data_dir()
                .map(|dir| dir.join("jethro"))
                .ok_or_else(|| {
                    jethro::Error::failed(
                        "There's no data folder on this system; pass --data or set JETHRO_DATA.",
                    )
                })?,
        },
    };
    let data = if data.is_absolute() {
        data
    } else {
        std::env::current_dir()?.join(data)
    };
    Ok(jethro::Context {
        data,
        now: chrono::Utc::now(),
        zone: system_zone(),
        home,
        cwd: std::env::current_dir()?,
        exe: std::env::current_exe()?,
        search_path: std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default(),
        environment: std::env::vars().collect(),
        read_secret: Box::new(read_secret),
    })
}

fn system_zone() -> chrono_tz::Tz {
    let named = std::env::var("TZ").ok().filter(|zone| !zone.is_empty());
    let linked = std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|target| {
            let text = target.to_string_lossy().into_owned();
            text.split_once("zoneinfo/")
                .map(|(_, zone)| zone.to_string())
        });
    named
        .or(linked)
        .and_then(|zone| zone.parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn read_secret() -> std::io::Result<String> {
    let mut line = String::new();
    if std::io::stdin().is_terminal() {
        eprint!("Value (hidden): ");
        let _ = std::io::stderr().flush();
        let hidden = Hidden::start();
        std::io::stdin().read_line(&mut line)?;
        drop(hidden);
        eprintln!();
    } else {
        std::io::stdin().read_line(&mut line)?;
    }
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

struct Hidden(Option<libc::termios>);

impl Hidden {
    fn start() -> Self {
        let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
        // WARNING: termios calls are unsafe FFI; they only change this terminal's echo flag.
        let saved = unsafe {
            (libc::tcgetattr(libc::STDIN_FILENO, settings.as_mut_ptr()) == 0)
                .then(|| settings.assume_init())
        };
        if let Some(saved) = saved {
            let mut quiet = saved;
            quiet.c_lflag &= !libc::ECHO;
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &quiet) };
        }
        Self(saved)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        if let Some(saved) = self.0 {
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved) };
        }
    }
}
