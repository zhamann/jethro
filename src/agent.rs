use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::apps::{App, Facts, Reply, Sandbox, Session, Start};
use crate::context::{Context, unique};
use crate::error::{Error, Result};
use crate::process::{self, Ended, Shown, Spec};
use crate::store::{Started, State};

const GRACE: Duration = Duration::from_secs(3);
const INSTALLED_TOOLS: [&str; 3] = ["/opt", "/usr/local", "/Library/Developer/CommandLineTools"];

#[derive(clap::Args)]
pub struct Call {
    #[arg(help = "The agent's app")]
    app: App,
    #[arg(help = "Files of instructions, joined in order, followed by anything on stdin")]
    prompt: Vec<PathBuf>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Carry on the conversation an earlier call in this run started under this name"
    )]
    session: Option<String>,
    #[arg(long, help = "Use this model instead of the app's default")]
    model: Option<String>,
    #[arg(
        long,
        value_name = "LEVEL",
        help = "How hard the model thinks, in the app's own words, such as low or high"
    )]
    effort: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Let the agent read this too. Repeat for each"
    )]
    read: Vec<PathBuf>,
    #[arg(long, help = "Let the agent search and read the web")]
    web: bool,
}

pub fn call(context: &Context, call: &Call) -> Result<String> {
    let outside =
        || Error::failed("`jethro agent` works inside a job. Call it from a script Jethro runs.");
    let folder = context
        .environment
        .get("JETHRO_RUN")
        .map(PathBuf::from)
        .ok_or_else(outside)?;
    let (store, settings) = context.installed()?;
    let run = store.running_in(&folder)?.ok_or_else(outside)?;
    let State::Started(Started { log, .. }) = run.state else {
        return Err(outside());
    };

    let app = call.app.facts();
    let prompt = instructions(context, &call.prompt)?;
    let program = installed(context, app)?;
    let sandbox = sandbox(
        context,
        &folder,
        settings.jobs_file.parent().unwrap_or(Path::new("/")),
        &program,
        &call.read,
    )?;
    let conversation = match &call.session {
        Some(session) => store.conversation(run.id, app.name, session)?,
        None => None,
    };
    let session = match (&call.session, &conversation) {
        (_, Some(conversation)) => Session::Continued(conversation),
        (Some(_), None) => Session::New,
        (None, None) => Session::Single,
    };
    let args = (app.arguments)(&Start {
        model: call.model.as_deref(),
        effort: call.effort.as_deref(),
        web: call.web,
        session,
        sandbox: &sandbox,
    });
    let mut env = context.small_environment(&context.callers_path());
    // WARNING: git refuses to run when it can't read ~/.gitconfig, which the sandbox hides.
    env.insert("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string());

    let agent = store.start_agent(run.id, app.name, call.session.as_deref())?;
    let (mut reply, answer) = ask(
        context,
        app,
        &Spec {
            program,
            args,
            cwd: folder,
            env,
            stdin: prompt,
            log: log.with_extension(format!("agent-{agent}.jsonl")),
            shown: Shown::InLog,
            limit: None,
            grace: GRACE,
        },
    )?;
    reply.model = reply.model.or_else(|| call.model.clone());
    store.finish_agent(agent, &reply)?;
    answer
}

fn installed(context: &Context, app: &Facts) -> Result<PathBuf> {
    let folders = context.callers_path().into_iter();
    let mut programs = folders.map(|folder| folder.join(app.name));
    programs.find(|path| path.is_file()).ok_or_else(|| {
        Error::failed(format!(
            "{} isn't installed, or its folder isn't on the script's PATH.",
            app.title
        ))
    })
}

fn ask(context: &Context, app: &Facts, spec: &Spec) -> Result<(Reply, Result<String>)> {
    let ended = process::run(spec)?;
    let mut reply = (app.read)(&process::tail(&spec.log, usize::MAX));
    let answer = match (ended, reply.answer.take()) {
        (Ended::Exited(0), Some(answer)) => Ok(answer),
        (Ended::Stopped, _) => Err(Error::failed(format!("{} was stopped.", app.title))),
        _ => {
            let complaint = reply
                .complaint
                .take()
                .unwrap_or_else(|| process::tail(&spec.log, 2_000));
            Err(app.explain(&complaint, reply.limit_resets, context.now(), &context.zone))
        }
    };
    reply.limit_resets = match &answer {
        Err(Error::UsageLimit { resets, .. }) => *resets,
        _ => None,
    };
    Ok((reply, answer))
}

fn instructions(context: &Context, files: &[PathBuf]) -> Result<String> {
    let read = |file: &PathBuf| {
        std::fs::read_to_string(context.cwd.join(file))
            .map_err(|error| Error::usage(format!("Can't read {}: {error}.", file.display())))
    };
    let mut parts = files.iter().map(read).collect::<Result<Vec<_>>>()?;
    let mut stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut given = String::new();
        stdin.read_to_string(&mut given)?;
        parts.push(given);
    }
    let parts = parts.iter().map(|part| part.trim());
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err(Error::usage(
            "The agent needs instructions: name a file, or pass them on stdin.",
        ));
    }
    Ok(parts.join("\n\n"))
}

fn sandbox(
    context: &Context,
    work: &Path,
    jobs: &Path,
    program: &Path,
    extra: &[PathBuf],
) -> Result<Sandbox> {
    let mut readable = vec![jobs.to_path_buf()];
    for path in extra {
        let path = context.cwd.join(path);
        let real = path
            .canonicalize()
            .map_err(|error| Error::usage(format!("Can't read {}: {error}.", path.display())))?;
        if let Some(hidden) = context.exposed_by(&real) {
            return Err(Error::usage(format!(
                "An agent can't read {}, because it holds {hidden}.",
                path.display()
            )));
        }
        readable.extend([path, real]);
    }
    readable.extend(
        context
            .callers_path()
            .into_iter()
            .chain(INSTALLED_TOOLS.map(PathBuf::from))
            .chain(program_folders(program))
            .filter(|dir| dir.is_dir() && context.exposed_by(dir).is_none()),
    );
    Ok(Sandbox {
        work: work.to_path_buf(),
        readable: unique(readable),
        hidden: vec![context.home.clone(), context.data.clone()],
    })
}

fn program_folders(program: &Path) -> Vec<PathBuf> {
    let mut steps = vec![program.to_path_buf()];
    while let Ok(target) = std::fs::read_link(&steps[steps.len() - 1]) {
        let next = match steps[steps.len() - 1].parent() {
            Some(parent) => parent.join(target),
            None => target,
        };
        if steps.contains(&next) {
            break;
        }
        steps.push(next);
    }
    steps.extend(program.canonicalize());
    let release = steps
        .iter()
        .skip(1)
        .filter_map(|step| step.parent().and_then(Path::parent))
        .map(Path::to_path_buf)
        .reduce(|shared, next| common(&shared, &next));
    program
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .chain(release)
        .collect()
}

fn common(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn finds_every_folder_an_app_is_installed_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (bin, app) = (root.join("bin"), root.join(".app"));
        std::fs::create_dir_all(app.join("versions/2.0/bin")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(app.join("versions/2.0/bin/app"), "").unwrap();
        symlink(app.join("versions/2.0"), app.join("current")).unwrap();
        symlink(app.join("current/bin/app"), bin.join("app")).unwrap();
        assert_eq!(program_folders(&bin.join("app")), [bin, app]);
    }
}
