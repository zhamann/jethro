use serde_json::Value;

use super::{Facts, Reply, Session, Start, events, flag, shown, words};
use crate::store::Tokens;

// WARNING: these act through the user's account, plugins, browser or screen, which the sandbox doesn't cover. Codex turns them on by default and gives each release more.
const OUTSIDE_THE_SANDBOX: [&str; 10] = [
    "apps",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "hooks",
    "image_generation",
    "in_app_browser",
    "plugins",
    "remote_plugin",
    "tool_suggest",
];

pub const FACTS: Facts = Facts {
    name: "codex",
    title: "Codex",
    sign_in: "codex login",
    arguments,
    read,
};

fn arguments(start: &Start) -> Vec<String> {
    let sandbox = start.sandbox;
    let work = shown(&sandbox.work);
    let readable = sandbox.readable.iter().map(|path| (shown(path), "read"));
    let hidden = sandbox.hidden.iter().map(|path| (shown(path), "deny"));
    let filesystem: Vec<String> = [
        (":minimal".to_string(), "read"),
        (":tmpdir".to_string(), "write"),
    ]
    .into_iter()
    .chain(readable)
    .chain(hidden)
    .chain([(work.clone(), "write")])
    .map(|(path, access)| format!("{}={}", quoted(&path), quoted(access)))
    .collect();
    let web = if start.web { "live" } else { "disabled" };
    let mut settings = vec![
        format!("default_permissions={}", quoted("jethro")),
        format!(
            "permissions.jethro.filesystem={{{}}}",
            filesystem.join(", ")
        ),
        "permissions.jethro.network.enabled=false".to_string(),
        format!("approval_policy={}", quoted("never")),
        format!("web_search={}", quoted(web)),
        "allow_login_shell=false".to_string(),
    ];
    settings.extend(OUTSIDE_THE_SANDBOX.map(|feature| format!("features.{feature}=false")));
    if let Some(effort) = start.effort {
        settings.push(format!("model_reasoning_effort={}", quoted(effort)));
    }
    let mut args = words(&[
        "exec",
        "--ignore-user-config",
        "--ignore-rules",
        "--skip-git-repo-check",
        "--json",
        "-C",
        &work,
    ]);
    args.extend(settings.iter().flat_map(|setting| words(&["-c", setting])));
    args.extend(flag("-m", start.model));
    match start.session {
        Session::Single => args.push("--ephemeral".to_string()),
        Session::New => {}
        Session::Continued(conversation) => args.extend(words(&["resume", conversation])),
    }
    args.push("-".to_string());
    args
}

fn read(transcript: &str) -> Reply {
    let mut reply = Reply::default();
    for event in events(transcript) {
        let text = |value: &Value| value.as_str().map(str::to_string);
        match event["type"].as_str() {
            Some("thread.started") => reply.conversation = text(&event["thread_id"]),
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                reply.answer = text(&event["item"]["text"]);
            }
            Some("turn.completed") => {
                let usage = |key: &str| event["usage"][key].as_i64().unwrap_or(0);
                let cached = usage("cached_input_tokens");
                reply.tokens = Tokens {
                    input: usage("input_tokens") - cached,
                    cached,
                    output: usage("output_tokens"),
                };
            }
            Some("error") => reply.complaint = text(&event["message"]),
            Some("turn.failed") => reply.complaint = text(&event["error"]["message"]),
            _ => {}
        }
    }
    reply
}

fn quoted(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{after, sandbox};
    use super::*;

    fn start(session: Session) -> Vec<String> {
        arguments(&Start {
            model: Some("gpt"),
            effort: Some("low"),
            web: false,
            session,
            sandbox: &sandbox(),
        })
    }

    #[test]
    fn allows_only_what_the_sandbox_names() {
        let args = start(Session::Single);
        let configs: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1].as_str())
            .collect();
        assert!(configs.contains(&"default_permissions=\"jethro\""));
        assert!(configs.contains(&"permissions.jethro.network.enabled=false"));
        assert!(configs.contains(&"permissions.jethro.filesystem={\":minimal\"=\"read\", \":tmpdir\"=\"write\", \"/jobs\"=\"read\", \"/home/u\"=\"deny\", \"/data\"=\"deny\", \"/data/runs/brief/1\"=\"write\"}"));
        assert!(configs.contains(&"web_search=\"disabled\""));
        assert!(configs.contains(&"features.apps=false"));
        assert!(configs.contains(&"features.plugins=false"));
        assert!(configs.contains(&"model_reasoning_effort=\"low\""));
        assert_eq!(after(&args, "-C"), "/data/runs/brief/1");
        assert_eq!(after(&args, "-m"), "gpt");
        assert_eq!(args.last().unwrap(), "-");
    }

    #[test]
    fn keeps_only_the_sessions_it_may_continue() {
        let kept = |args: &[String]| !args.contains(&"--ephemeral".to_string());
        assert!(!kept(&start(Session::Single)));
        assert!(kept(&start(Session::New)));
        let continued = start(Session::Continued("abc"));
        assert!(kept(&continued));
        assert_eq!(after(&continued, "resume"), "abc");
    }

    #[test]
    fn reads_the_answer_and_what_it_used() {
        let transcript = r#"{"type":"thread.started","thread_id":"t1"}
{"type":"item.completed","item":{"type":"agent_message","text":"Working"}}
{"type":"item.completed","item":{"type":"agent_message","text":"Done"}}
{"type":"turn.completed","usage":{"input_tokens":9,"cached_input_tokens":4,"output_tokens":2}}"#;
        let reply = read(transcript);
        assert_eq!(reply.answer.as_deref(), Some("Done"));
        assert_eq!(reply.conversation.as_deref(), Some("t1"));
        let tokens = Tokens {
            input: 5,
            cached: 4,
            output: 2,
        };
        assert_eq!(reply.tokens, tokens);
        let failed = read(r#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#);
        assert_eq!(failed.complaint.as_deref(), Some("usage limit reached"));
    }
}
