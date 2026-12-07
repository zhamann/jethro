//! Runs the real binary against the sample jobs folder, with fake `claude` and `codex`
//! programs that act like agents: they call Jethro's MCP server, run a command, write a
//! draft and record the result. No real app, secret store or scheduler is touched.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// Acts as an agent when given a Jethro MCP server, and as a usage ping otherwise.
const FAKE_AGENT: &str = r##"#!/bin/sh
all="$*"
case "$all" in
  *serve*) ;;
  *) echo '{"type":"result","usage":{"input_tokens":3,"output_tokens":1}}'; exit 0 ;;
esac
cat > "$JETHRO_RUN/stdin.txt"
for arg in "$@"; do printf '%s\n' "$arg"; done > "$JETHRO_RUN/args.txt"
run=$(printf '%s' "$all" | sed -n 's/.*"--run", *"\([0-9]*\)".*/\1/p')
printf '%s\n' "# Lanternfish 2.0" "It's out." > "$JETHRO_RUN/brief.md"
{
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"command","arguments":{"name":"feeds"}}}'
  echo '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"record","arguments":{"status":"ok","summary":"Wrote the brief","outputs":["brief.md"]}}}'
} | jethro --data "$JETHRO_DATA" serve --run "$run" > "$JETHRO_RUN/mcp.txt"
echo '{"type":"result","usage":{"input_tokens":7,"output_tokens":2}}'
"##;

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("sample"),
            &root.join("jobs"),
        );
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for app in ["claude", "codex"] {
            let path = bin.join(app);
            std::fs::write(&path, FAKE_AGENT).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(
            root.join("data/config.toml"),
            format!(
                "timezone = \"America/Chicago\"\npath = [\"{}\", \"/usr/bin\", \"/bin\"]\n",
                bin.display()
            ),
        )
        .unwrap();
        let world = Self { _dir: dir, root };
        world.ok(&["add", &world.root.join("jobs").display().to_string()]);
        world
    }

    fn jethro(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_jethro"))
            .arg("--data")
            .arg(self.root.join("data"))
            .args(args)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env("USER", "sam")
            .env("PATH", "/usr/bin:/bin")
            .env("TZ", "America/Chicago")
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.jethro(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn secret(&self, name: &str, value: &str) {
        let mut set = Command::new(env!("CARGO_BIN_EXE_jethro"))
            .arg("--data")
            .arg(self.root.join("data"))
            .args(["secret", "set", name])
            .env_clear()
            .env("HOME", self.root.join("home"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut set.stdin.take().unwrap(), value.as_bytes()).unwrap();
        assert!(set.wait().unwrap().success());
    }

    fn declare(&self, name: &str, effect: &str, script: &str) {
        let jobs = self.root.join("jobs");
        let path = jobs.join("bin").join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml = jobs.join("jethro.toml");
        let text = std::fs::read_to_string(&toml).unwrap()
            + &format!(
                "\n[commands.{name}]\nrun = \"bin/{name}\"\nsummary = \"Use the token.\"\neffect = \"{effect}\"\nsecrets = {{ TOKEN = \"feed-token\" }}\n"
            );
        std::fs::write(&toml, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|_| panic!("{path} is missing"))
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn agent_run(world: &World) -> (Value, String) {
    let run = world.ok(&["run", "weekly-brief", "--wait"]);
    let folder = run["folder"].as_str().unwrap().to_string();
    assert_eq!(run["status"], "ok", "{run}");
    assert_eq!(run["summary"], "Wrote the brief");
    assert_eq!(run["outputs"][0], format!("{folder}/brief.md"));
    assert_eq!(run["usage"]["input_tokens"], 7);
    assert_eq!(run["live"], false);
    let mcp = world.read(&format!("{folder}/mcp.txt"));
    assert!(mcp.contains("Lanternfish 2.0 released"), "{mcp}");
    let stdin = world.read(&format!("{folder}/stdin.txt"));
    assert!(stdin.contains("# Weekly brief"));
    assert!(
        stdin.contains("posts.json in your working folder"),
        "{stdin}"
    );
    let shown = world.ok(&["show", "weekly-brief", "--prompt"]);
    assert_eq!(shown["prompt"].as_str().unwrap(), stdin);
    (run, world.read(&format!("{folder}/args.txt")))
}

#[test]
fn a_claude_job_runs_through_its_tools() {
    let world = World::new();
    let (_, args) = agent_run(&world);
    let data = world.root.join("data").display().to_string();
    assert!(args.contains("dontAsk"));
    assert!(args.contains("\"failIfUnavailable\":true"));
    assert!(args.contains(&format!(
        "\"denyRead\":[\"{}\",\"{data}\"]",
        world.root.join("home").display()
    )));
    assert!(args.contains("mcp__jethro"));
}

#[test]
fn a_codex_job_runs_through_its_tools() {
    let world = World::new();
    let header = world.root.join("jobs/news/weekly-brief/AUTOMATION.md");
    let text = std::fs::read_to_string(&header)
        .unwrap()
        .replace("app: claude", "app: codex");
    std::fs::write(&header, text).unwrap();
    let (run, args) = agent_run(&world);
    assert_eq!(run["app"], "codex");
    let data = world.root.join("data").display().to_string();
    assert!(args.contains("--ignore-user-config"));
    assert!(args.contains(&format!("\"{data}\"=\"deny\"")), "{args}");
    assert!(args.contains("mcp_servers.jethro.default_tools_approval_mode=\"approve\""));
}

#[test]
fn a_script_job_that_needs_no_evidence_is_ok_when_it_succeeds() {
    let world = World::new();
    let run = world.ok(&["run", "claude-window", "--wait"]);
    assert_eq!(run["status"], "ok", "{run}");
    assert_eq!(run["summary"], "`jethro ping claude` finished");
    assert_eq!(run["usage"]["input_tokens"], 3);
}

#[test]
fn a_script_that_is_a_declared_command_gets_its_secrets() {
    let world = World::new();
    let jobs = world.root.join("jobs");
    world.declare(
        "token",
        "read",
        "#!/bin/sh\nprintf '%s' \"$TOKEN\" > \"$JETHRO_RUN/token.txt\"\n",
    );
    std::fs::create_dir_all(jobs.join("upkeep/token")).unwrap();
    std::fs::write(
        jobs.join("upkeep/token/AUTOMATION.md"),
        "---\nid: token\napp: script\nrun: bin/token\nschedule: daily 03:00\nlate_after: 1h\ndone_when: it ran\nevidence: none\napproval: none\n---\n# Token\n",
    )
    .unwrap();
    let missing = world.ok(&["run", "token", "--wait"]);
    assert_eq!(missing["status"], "failed", "{missing}");
    assert!(
        missing["summary"].as_str().unwrap().contains("feed-token"),
        "{missing}"
    );
    world.secret("feed-token", "s3cret");
    let run = world.ok(&["run", "token", "--wait"]);
    assert_eq!(run["status"], "ok", "{run}");
    let folder = run["folder"].as_str().unwrap();
    assert_eq!(world.read(&format!("{folder}/token.txt")), "s3cret");
}

#[test]
fn a_person_calls_a_declared_command_with_its_secrets() {
    let world = World::new();
    world.declare(
        "mailbox",
        "change",
        "#!/bin/sh\nprintf '%s %s in %s' \"$TOKEN\" \"$*\" \"$(pwd)\"\n",
    );
    world.declare("send", "contact", "#!/bin/sh\necho sent\n");
    world.secret("feed-token", "s3cret");
    let called = world.ok(&["call", "mailbox", "draft", "3", "--body-file", "body.md"]);
    let jobs = world.root.join("jobs");
    assert_eq!(called["exit_code"], 0, "{called}");
    assert_eq!(
        called["stdout"],
        format!("s3cret draft 3 --body-file body.md in {}", jobs.display())
    );
    let chosen = world.ok(&["call", "--folder", &jobs.display().to_string(), "mailbox"]);
    assert_eq!(chosen["exit_code"], 0, "{chosen}");
    for (args, refusal) in [
        (&["call", "send", "now"][..], "only from an ask"),
        (&["call", "nothing"][..], "declares a command nothing"),
        (
            &["call", "--folder", "/", "mailbox"][..],
            "isn't a registered jobs folder",
        ),
    ] {
        let output = world.jethro(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(refusal), "{stderr}");
    }
}

#[test]
fn the_report_and_check_work_from_the_database_alone() {
    let world = World::new();
    world.ok(&["live", "weekly-brief"]);
    let report = world.ok(&["status"]);
    assert_eq!(report["off"][0], "claude-window");
    assert_eq!(report["next"][0]["job"], "weekly-brief");
    let markdown = world.jethro(&["status", "--format", "markdown"]);
    let markdown = String::from_utf8_lossy(&markdown.stdout);
    assert!(markdown.starts_with("# Jethro report"), "{markdown}");
    let checked = world.ok(&["check"]);
    assert_eq!(checked["apps"][0]["signed_in"], false);
}
