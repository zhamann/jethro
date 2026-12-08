//! How to start Codex. Nothing outside this module names its flags.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SERVER, Sandbox, Server, words};

const SERVER_TIMEOUT_SECONDS: i64 = 3600;

/// Codex reads only what its permission profile lists, from a minimal system set up;
/// the more specific entry wins, so the work folder can sit inside a denied data folder.
pub fn agent(model: Option<&str>, sandbox: &Sandbox, server: &Server) -> Vec<String> {
    let mut filesystem: Vec<(String, &str)> = vec![
        (":minimal".to_string(), "read"),
        (":tmpdir".to_string(), "write"),
    ];
    filesystem.extend(
        sandbox
            .readable
            .iter()
            .map(|path| (path.display().to_string(), "read")),
    );
    filesystem.extend(
        sandbox
            .hidden
            .iter()
            .map(|path| (path.display().to_string(), "deny")),
    );
    filesystem.push((sandbox.work.display().to_string(), "write"));
    let mut args = base(model, &sandbox.work);
    args.extend(config("default_permissions", &quoted("jethro")));
    args.extend(config("permissions.jethro.filesystem", &table(&filesystem)));
    args.extend(config("permissions.jethro.network.enabled", "false"));
    args.extend(config("approval_policy", &quoted("never")));
    args.extend(config("web_search", &quoted("live")));
    args.extend(config(
        &format!("mcp_servers.{SERVER}.command"),
        &quoted(&server.program.display().to_string()),
    ));
    let server_args: Vec<String> = server.args.iter().map(|arg| quoted(arg)).collect();
    args.extend(config(
        &format!("mcp_servers.{SERVER}.args"),
        &format!("[{}]", server_args.join(", ")),
    ));
    args.extend(config(
        &format!("mcp_servers.{SERVER}.default_tools_approval_mode"),
        &quoted("approve"),
    ));
    args.extend(config(
        &format!("mcp_servers.{SERVER}.tool_timeout_sec"),
        &SERVER_TIMEOUT_SECONDS.to_string(),
    ));
    args.push("-".to_string());
    args
}

/// Codex can't turn its shell off, so the reviewer gets a read-only one that sees the
/// system, the app's own folders and the review folder. It writes its answer to a file.
pub fn reviewer(
    model: Option<&str>,
    schema: &Path,
    folder: &Path,
    readable: &[PathBuf],
) -> (Vec<String>, PathBuf) {
    let answer = folder.join("answer.json");
    let mut filesystem = vec![(":minimal".to_string(), "read")];
    filesystem.extend(
        readable
            .iter()
            .map(|path| (path.display().to_string(), "read")),
    );
    filesystem.push((folder.display().to_string(), "read"));
    let mut args = base(model, folder);
    args.extend(["--output-schema".to_string(), schema.display().to_string()]);
    args.extend(["-o".to_string(), answer.display().to_string()]);
    args.extend(config("default_permissions", &quoted("review")));
    args.extend(config("permissions.review.filesystem", &table(&filesystem)));
    args.extend(config("approval_policy", &quoted("never")));
    args.extend(config("web_search", &quoted("live")));
    args.push("-".to_string());
    (args, answer)
}

pub fn review_answer(answer: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(answer).ok()?).ok()
}

pub fn ping() -> Vec<String> {
    let mut args = words(&[
        "exec",
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--skip-git-repo-check",
        "--json",
    ]);
    args.extend(config("model_reasoning_effort", &quoted("low")));
    args.extend(config("default_permissions", &quoted(":read-only")));
    args.extend(config("web_search", &quoted("disabled")));
    args.push("Reply OK.".to_string());
    args
}

pub fn status() -> Vec<String> {
    words(&["login", "status"])
}

pub const SIGN_IN: &str = "codex login";

fn base(model: Option<&str>, folder: &Path) -> Vec<String> {
    let mut args = words(&["exec"]);
    if let Some(model) = model {
        args.extend(words(&["-m", model]));
    }
    args.extend(words(&[
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--skip-git-repo-check",
        "--json",
        "-C",
    ]));
    args.push(folder.display().to_string());
    args
}

fn config(key: &str, value: &str) -> [String; 2] {
    ["-c".to_string(), format!("{key}={value}")]
}

fn quoted(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

fn table(entries: &[(String, &str)]) -> String {
    let items: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("{}={}", quoted(key), quoted(value)))
        .collect();
    format!("{{{}}}", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::tests::{after, sandbox, server};

    #[test]
    fn allows_reads_only_where_the_job_needs() {
        let args = agent(Some("gpt"), &sandbox(), &server());
        assert_eq!(&args[..3], ["exec", "-m", "gpt"]);
        assert_eq!(args.last().unwrap(), "-");
        let configs: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1].as_str())
            .collect();
        assert!(configs.contains(&"default_permissions=\"jethro\""));
        assert!(configs.contains(&"permissions.jethro.filesystem={\":minimal\"=\"read\", \":tmpdir\"=\"write\", \"/jobs\"=\"read\", \"/home/u\"=\"deny\", \"/data\"=\"deny\", \"/data/runs/brief/1\"=\"write\"}"));
        assert!(configs.contains(&"mcp_servers.jethro.args=[\"serve\", \"--run\", \"7\"]"));
        assert!(configs.contains(&"mcp_servers.jethro.default_tools_approval_mode=\"approve\""));
        assert_eq!(after(&args, "-C"), "/data/runs/brief/1");
    }

    #[test]
    fn reviews_with_a_schema_and_an_answer_file() {
        let (args, answer) = reviewer(
            None,
            Path::new("/t/schema.json"),
            Path::new("/t"),
            &[PathBuf::from("/apps/codex")],
        );
        assert_eq!(answer, Path::new("/t/answer.json"));
        assert_eq!(after(&args, "--output-schema"), "/t/schema.json");
        assert!(args.contains(&"default_permissions=\"review\"".to_string()));
    }
}
