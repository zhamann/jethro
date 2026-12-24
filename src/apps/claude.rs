use std::path::Path;

use chrono::DateTime;
use serde_json::{Value, json};

use super::{Reply, Session, Start, shown, words};

// WARNING: Glob and Grep search outside the sandbox, so an agent searches with its shell instead.
const TOOLS: [&str; 4] = ["Bash", "Read", "Edit", "Write"];
const WEB_TOOLS: [&str; 2] = ["WebSearch", "WebFetch"];
pub const SIGN_IN: &str = "claude auth login";

pub fn arguments(start: &Start) -> Vec<String> {
    let sandbox = start.sandbox;
    let rule = |tool: &str, path: &Path| format!("{tool}(/{}/**)", path.display());
    let web = if start.web { &WEB_TOOLS[..] } else { &[] };
    let mut allow = words(&["Bash"]);
    allow.extend(words(web));
    for path in sandbox.readable.iter().chain([&sandbox.work]) {
        allow.push(rule("Read", path));
    }
    allow.push(rule("Edit", &sandbox.work));
    allow.push(rule("Write", &sandbox.work));
    let readable: Vec<String> = sandbox
        .readable
        .iter()
        .chain([&sandbox.work])
        .map(|path| shown(path))
        .collect();
    let hidden: Vec<String> = sandbox.hidden.iter().map(|path| shown(path)).collect();
    let settings = json!({
        "permissions": { "allow": allow, "deny": [] },
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            "allowUnsandboxedCommands": false,
            "autoAllowBashIfSandboxed": true,
            "filesystem": {
                "allowWrite": [shown(&sandbox.work)],
                "denyRead": hidden,
                "allowRead": readable,
            },
        },
    });
    let mut args = words(&[
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--tools",
    ]);
    args.push([&TOOLS, web].concat().join(","));
    args.extend(["--settings".to_string(), settings.to_string()]);
    if let Some(model) = start.model {
        args.extend(words(&["--model", model]));
    }
    if let Some(effort) = start.effort {
        args.extend(words(&["--effort", effort]));
    }
    match start.session {
        Session::Single => args.extend(words(&["--no-session-persistence"])),
        Session::New => {}
        Session::Continued(conversation) => args.extend(words(&["--resume", conversation])),
    }
    args
}

pub fn read(transcript: &str) -> Reply {
    let mut reply = Reply::default();
    for event in transcript
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let text = |key: &str| event[key].as_str().map(str::to_string);
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => reply.model = text("model"),
            Some("rate_limit_event") => {
                let limit = &event["rate_limit_info"];
                let stops_work = limit["status"] == "rejected" && limit["isUsingOverage"] != true;
                reply.limit_resets = limit["resetsAt"]
                    .as_i64()
                    .filter(|_| stops_work)
                    .and_then(|at| DateTime::from_timestamp(at, 0));
            }
            Some("result") => {
                let usage = |key: &str| event["usage"][key].as_i64().unwrap_or(0);
                reply.conversation = text("session_id");
                reply.input_tokens = usage("input_tokens") + usage("cache_creation_input_tokens");
                reply.cached_tokens = usage("cache_read_input_tokens");
                reply.output_tokens = usage("output_tokens");
                if event["is_error"] == false {
                    reply.answer = text("result");
                } else {
                    reply.complaint = text("result");
                }
            }
            _ => {}
        }
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::super::tests::{after, sandbox};
    use super::*;

    fn start(session: Session) -> Vec<String> {
        arguments(&Start {
            model: Some("opus"),
            effort: Some("low"),
            web: false,
            session,
            sandbox: &sandbox(),
        })
    }

    #[test]
    fn sandboxes_the_shell() {
        let args = start(Session::Single);
        let settings: Value = serde_json::from_str(after(&args, "--settings")).unwrap();
        let rules = &settings["sandbox"];
        assert_eq!(rules["enabled"], true);
        assert_eq!(rules["failIfUnavailable"], true);
        assert_eq!(rules["allowUnsandboxedCommands"], false);
        assert_eq!(
            rules["filesystem"],
            json!({
                "allowWrite": ["/data/runs/brief/1"],
                "denyRead": ["/home/u", "/data"],
                "allowRead": ["/jobs", "/data/runs/brief/1"],
            })
        );
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!("Edit(//data/runs/brief/1/**)")));
        assert!(!allow.contains(&json!("Edit(//jobs/**)")));
        let tools = after(&args, "--tools");
        assert!(!tools.contains("Grep") && !tools.contains("Glob"));
        assert_eq!(after(&args, "--permission-mode"), "dontAsk");
        assert_eq!(after(&args, "--setting-sources"), "");
        assert_eq!(after(&args, "--model"), "opus");
        assert_eq!(after(&args, "--effort"), "low");
    }

    #[test]
    fn reaches_the_web_only_when_asked() {
        let offline = start(Session::Single);
        assert!(!offline.iter().any(|arg| arg.contains("Web")));
        let online = arguments(&Start {
            model: None,
            effort: None,
            web: true,
            session: Session::Single,
            sandbox: &sandbox(),
        });
        assert!(after(&online, "--tools").ends_with(",WebSearch,WebFetch"));
        let settings: Value = serde_json::from_str(after(&online, "--settings")).unwrap();
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!("WebSearch")) && allow.contains(&json!("WebFetch")));
    }

    #[test]
    fn keeps_only_the_sessions_it_may_continue() {
        let kept = |args: &[String]| !args.contains(&"--no-session-persistence".to_string());
        assert!(!kept(&start(Session::Single)));
        assert!(kept(&start(Session::New)));
        let continued = start(Session::Continued("abc"));
        assert!(kept(&continued));
        assert_eq!(after(&continued, "--resume"), "abc");
    }

    #[test]
    fn reads_the_answer_and_what_it_used() {
        let init = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5"}"#;
        let result = r#"{"type":"result","is_error":false,"result":"Done","session_id":"abc","usage":{"input_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":400,"output_tokens":5}}"#;
        assert_eq!(
            read(&format!("{init}\nnot json\n{result}\n")),
            Reply {
                answer: Some("Done".to_string()),
                conversation: Some("abc".to_string()),
                model: Some("claude-opus-5-5".to_string()),
                input_tokens: 32,
                cached_tokens: 400,
                output_tokens: 5,
                complaint: None,
                limit_resets: None,
            }
        );
        let failed = read(r#"{"type":"result","is_error":true,"result":"You've hit your limit"}"#);
        assert_eq!(failed.answer, None);
        assert_eq!(failed.complaint.as_deref(), Some("You've hit your limit"));
    }

    #[test]
    fn reads_when_a_reached_limit_resets() {
        let event = |status: &str, overage: bool| {
            format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"{status}","resetsAt":1798134000,"rateLimitType":"five_hour","isUsingOverage":{overage}}}}}"#
            )
        };
        let at = DateTime::from_timestamp(1_798_134_000, 0);
        assert_eq!(read(&event("rejected", false)).limit_resets, at);
        assert_eq!(read(&event("rejected", true)).limit_resets, None);
        assert_eq!(read(&event("allowed", false)).limit_resets, None);
    }
}
