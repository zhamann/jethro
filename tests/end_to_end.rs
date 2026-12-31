use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tempfile::TempDir;

const LAUNCHCTL: &str = r#"#!/bin/sh
case "$1" in
  print) [ -e "$HOME/loaded" ] ;;
  bootstrap) cp "$3" "$HOME/loaded" ;;
  bootout) rm "$HOME/loaded" ;;
esac
"#;
const CRONTAB: &str = r#"#!/bin/sh
case "$1" in
  -l) cat "$HOME/crontab" 2>/dev/null || { echo "no crontab for sam" >&2; exit 1; } ;;
  -) cat > "$HOME/crontab" ;;
esac
"#;
const WRITER: &str = r#"#!/bin/sh
echo "$@" >> "$HOME/calls"
env > "$HOME/agent-env"
cat > "$HOME/prompt"
echo '{"type":"system","subtype":"init","model":"claude-made-up"}'
link=https://example.com/wrong
case "$*" in *"--resume talk-1"*) link=https://example.com/lanternfish-2 ;; esac
echo "[Lanternfish 2.0]($link) is out." > brief.md
echo '{"type":"result","is_error":false,"result":"Wrote it","session_id":"talk-1","usage":{"input_tokens":1000,"cache_read_input_tokens":5000,"output_tokens":20}}'
"#;

const GH: &str = r#"#!/bin/sh
echo "$@" > "$HOME/gh-call"
echo https://example.com/pull/1
"#;
const CALCULATOR: &str = r#"
git config --global user.name Sam
git config --global user.email sam@example.com
git init --quiet --initial-branch=main project
mkdir project/tests
echo old > project/tests/old
echo code > project/code.txt
git -C project add .
git -C project commit --quiet -m start
git clone --quiet --bare project jobs/repos/calculator.git
"#;

struct Ran {
    code: i32,
    out: String,
    err: String,
}

struct Bench {
    dir: TempDir,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bench = Self { dir };
        for folder in ["home/.local/bin", "system"] {
            std::fs::create_dir_all(bench.path(folder)).unwrap();
        }
        let copied = Command::new("cp")
            .args(["-R", "sample"])
            .arg(bench.path("home/jobs"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status();
        assert!(copied.unwrap().success());
        bench.program("system/launchctl", LAUNCHCTL);
        bench.program("system/crontab", CRONTAB);
        bench
    }

    fn installed(jobs: &str) -> Self {
        let bench = Self::new();
        bench.write("home/jobs/jobs.toml", jobs);
        bench.ok(&["install", "jobs/jobs.toml"]);
        bench
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
    }

    fn program(&self, name: &str, text: &str) {
        self.write(name, text);
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.path(name), mode).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn command(&self, args: &[&str]) -> Command {
        let system = self.path("system");
        let mut command = Command::new(env!("CARGO_BIN_EXE_jethro"));
        command
            .arg("--data")
            .arg(self.path("data"))
            .args(args)
            .current_dir(self.path("home"))
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", format!("{}:/usr/bin:/bin", system.display()))
            .env("TZ", "America/Chicago")
            .env("SECRET", "hunter2")
            .stdin(Stdio::null());
        command
    }

    fn call(&self, args: &[&str]) -> Ran {
        let output = self.command(args).output().unwrap();
        Ran {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let ran = self.call(args);
        assert_eq!(ran.code, 0, "{args:?}: {}{}", ran.out, ran.err);
        ran.out
    }

    fn fails(&self, args: &[&str]) -> String {
        let ran = self.call(args);
        assert_ne!(ran.code, 0, "{args:?}: {}", ran.out);
        ran.err
    }

    fn start(&self, args: &[&str]) -> Child {
        self.command(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn shell(&self, script: &str) -> String {
        let output = Command::new("/bin/sh")
            .args(["-ec", script])
            .current_dir(self.path("home"))
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn change(&self, sql: &str) {
        let database = Connection::open(self.path("data/jethro.db")).unwrap();
        database.execute_batch(sql).unwrap();
    }

    fn last_checked(&self, at: &str) {
        self.change(&format!("UPDATE settings SET checked_at = '{at}'"));
    }

    fn wait_for(&self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.path(name).exists() {
            assert!(Instant::now() < deadline, "{name} never appeared");
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn names(folder: &Path) -> usize {
    std::fs::read_dir(folder).map_or(0, Iterator::count)
}

#[test]
fn writes_checks_fixes_and_publishes_a_brief() {
    let bench = Bench::new();
    bench.program("home/.local/bin/claude", WRITER);
    bench.ok(&["install", "jobs/jobs.toml"]);
    let shown = bench.ok(&["run", "weekly-brief"]);
    assert!(
        shown
            .trim_end()
            .lines()
            .last()
            .unwrap()
            .starts_with("Published archive/"),
        "{shown}"
    );
    assert_eq!(names(&bench.path("home/jobs/archive")), 1);

    let calls = bench.read("home/calls");
    let calls: Vec<&str> = calls.lines().collect();
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].contains("--resume") && calls[1].contains("--resume talk-1"));
    assert!(
        bench
            .read("home/prompt")
            .starts_with("`problems.txt` lists")
    );
    let env = bench.read("home/agent-env");
    assert!(env.contains("HOME=") && !env.contains("hunter2") && !env.contains("JETHRO_"));

    let history = bench.ok(&["history", "weekly-brief"]);
    assert!(
        history.contains("claude-made-up: 2,000 tokens in, 10,000 cached, 40 out"),
        "{history}"
    );
    assert!(history.contains("  ok in "), "{history}");
    assert!(bench.ok(&["status"]).contains("Published archive/"));

    bench.ok(&["run", "weekly-brief"]);
    let usage = bench.ok(&["usage", "--days", "30"]);
    let words: Vec<&str> = usage.lines().last().unwrap().split_whitespace().collect();
    assert_eq!(
        words,
        [
            "weekly-brief",
            "claude-made-up",
            "2",
            "4,000",
            "20,000",
            "80"
        ]
    );
}

#[test]
fn proposes_an_agents_code_only_when_it_stays_in_bounds() {
    let bench = Bench::new();
    bench.program("home/.local/bin/gh", GH);
    bench.shell(CALCULATOR);
    let writes = |files: &str| {
        let answer = r#"{"type":"result","is_error":false,"result":"Covers it","session_id":"s"}"#;
        bench.program(
            "home/.local/bin/claude",
            &format!(
                "#!/bin/sh\nfor file in {files}; do echo new > code/$file; done\necho '{answer}'\n"
            ),
        );
    };
    bench.ok(&["install", "jobs/jobs.toml"]);

    writes("tests/new code.txt");
    let refused = bench.fails(&["run", "missing-tests"]);
    assert!(refused.contains("outside tests/: code.txt"), "{refused}");
    assert_eq!(bench.read("home/gh-call"), "");

    writes("");
    assert!(
        bench
            .ok(&["run", "missing-tests"])
            .contains("No test worth adding")
    );

    writes("tests/new");
    let shown = bench.ok(&["run", "missing-tests"]);
    assert!(shown.contains("https://example.com/pull/1"), "{shown}");
    let changed = bench.shell(
        "cd project; for branch in $(git branch --list 'missing-tests-*'); do git diff --name-only main $branch; done",
    );
    assert_eq!(changed, "tests/new\n");
}

#[test]
fn a_job_that_outlasts_its_limit_fails_and_lets_the_next_one_run() {
    let bench = Bench::installed(
        r#"
on_failure = "bin/alert"
limit = "1s"
[stuck]
schedule = "every 1440m"
run = "sleep 60; touch finished"
[next]
schedule = "every 60m"
run = "touch ran"
"#,
    );
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    assert_eq!(
        bench.read("home/jobs/failures.txt"),
        "stuck: Stopped at its time limit of 1s\n"
    );
    assert!(bench.path("home/jobs/ran").exists());
    assert!(!bench.path("home/jobs/finished").exists());
}

#[test]
fn old_files_are_deleted_and_the_history_stays() {
    let job = "[job]\nschedule = \"every 525600m\"\nrun = \"touch $JETHRO_RUN/made; echo fine\"\n";
    let bench = Bench::installed(job);
    bench.ok(&["run", "job"]);
    for old in [
        "data/runs/job/20260101-000000",
        "data/logs/job/20260101-000000.log",
        "data/logs/job/20260101-000000.agent-1.jsonl",
        "data/logs/job/notes",
    ] {
        let path = bench.path("").join(old);
        if old.contains("runs") {
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("made"), "").unwrap();
        } else {
            std::fs::write(path, "").unwrap();
        }
    }
    bench.ok(&["tick"]);
    assert_eq!(names(&bench.path("data/runs/job")), 2);

    bench.write("home/jobs/jobs.toml", &format!("keep = \"1d\"\n{job}"));
    bench.ok(&["tick"]);
    assert_eq!(names(&bench.path("data/runs/job")), 1);
    assert_eq!(names(&bench.path("data/logs/job")), 2);
    assert!(!bench.ok(&["history", "job"]).contains("deleted"));

    bench.write("home/jobs/jobs.toml", &format!("keep = \"1s\"\n{job}"));
    thread::sleep(Duration::from_secs(3));
    bench.ok(&["tick"]);
    assert_eq!(names(&bench.path("data/runs/job")), 0);
    assert!(bench.path("data/logs/job/notes").exists());
    let history = bench.ok(&["history", "job"]);
    assert!(
        history.contains("fine") && history.contains("Files: deleted"),
        "{history}"
    );
}

#[test]
fn due_jobs_run_at_the_same_time() {
    let meet = |own: &str, other: &str| {
        format!(
            "[{own}]\nschedule = \"every 60m\"\nlimit = \"20s\"\nrun = \"touch {own}; until [ -e {other} ]; do sleep 0.1; done; echo met\"\n"
        )
    };
    let bench = Bench::installed(&(meet("one", "two") + &meet("two", "one")));
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    for job in ["one", "two"] {
        let history = bench.ok(&["history", job]);
        assert!(
            history.contains("  ok in ") && history.contains("met"),
            "{history}"
        );
    }
}

#[test]
fn a_job_never_overlaps_itself() {
    let bench = Bench::installed(
        "keep = \"1s\"\n[slow]\nschedule = \"every 60m\"\nrun = \"echo ran >> runs; touch $JETHRO_RUN/started started; until [ -e go ]; do sleep 0.1; done; ls $JETHRO_RUN\"\n",
    );
    let mut by_hand = bench.start(&["run", "slow"]);
    bench.wait_for("home/jobs/started");
    thread::sleep(Duration::from_secs(2));
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/runs"), "ran\n");
    let status = bench.ok(&["status"]);
    assert!(
        status.contains("running") && status.contains("waiting"),
        "{status}"
    );
    bench.write("home/jobs/go", "");
    by_hand.wait().unwrap();
    let history = bench.ok(&["history", "slow"]);
    assert!(history.contains("  started\n"), "{history}");
    bench.ok(&["tick"]);
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/runs"), "ran\nran\n");
}

#[test]
fn runs_each_due_job_once_in_order_and_reports_failures() {
    let bench = Bench::installed(
        r#"
at_once = 1
on_failure = "bin/alert"
[second]
schedule = "every 60m"
run = "echo second >> order; echo broke >&2; exit 3"
[first]
schedule = "every 1440m"
run = "echo first >> order; echo fine"
"#,
    );
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/order"), "");
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/order"), "first\nsecond\n");
    assert_eq!(bench.read("home/jobs/failures.txt"), "second: broke\n");
    let history = bench.ok(&["history", "second"]);
    assert!(history.contains("  failed in ") && history.contains("broke"));
}

#[test]
fn a_run_that_was_cut_off_counts_as_failed() {
    let bench = Bench::installed(
        "on_failure = \"bin/alert\"\n[slow]\nschedule = \"every 60m\"\nrun = \"touch started; sleep 60; touch finished\"\n",
    );
    bench.last_checked("2026-01-05T00:00:00Z");
    let mut tick = bench.start(&["tick"]);
    bench.wait_for("home/jobs/started");
    assert!(bench.ok(&["status"]).contains("running"));
    assert!(
        bench
            .fails(&["run", "slow"])
            .contains("slow is already running")
    );
    assert!(
        bench
            .fails(&["install", "jobs/jobs.toml"])
            .contains("Jobs are running")
    );
    let stopped = Command::new("kill").arg(tick.id().to_string()).status();
    assert!(stopped.unwrap().success());
    tick.wait().unwrap();
    bench.ok(&["tick"]);
    assert_eq!(
        bench.read("home/jobs/failures.txt"),
        "slow: Cut off before it finished\n"
    );
    assert!(!bench.path("home/jobs/finished").exists());
}

#[test]
fn uninstall_ends_every_running_job_and_stops_the_schedule() {
    let bench = Bench::installed(
        "at_once = 1\non_failure = \"bin/alert\"\n[slow]\nschedule = \"every 60m\"\nrun = \"touch started; sleep 60\"\n[by-hand]\nschedule = \"every 525600m\"\nrun = \"touch by-hand; sleep 60\"\n[waits]\nschedule = \"every 60m\"\nrun = \"touch waited\"\n",
    );
    bench.last_checked("2026-01-05T00:00:00Z");
    let mut tick = bench.start(&["tick"]);
    let mut by_hand = bench.start(&["run", "by-hand"]);
    bench.wait_for("home/jobs/started");
    bench.wait_for("home/jobs/by-hand");
    bench.ok(&["uninstall"]);
    tick.wait().unwrap();
    by_hand.wait().unwrap();
    assert!(bench.ok(&["history", "waits"]).contains("hasn't run yet"));
    let status = bench.ok(&["status"]);
    assert!(status.starts_with("The schedule is off"), "{status}");
    assert!(status.contains("Cut off before it finished"), "{status}");
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    assert_eq!(names(&bench.path("data/runs/slow")), 1);
    assert!(!bench.path("home/jobs/waited").exists());
    assert_eq!(bench.read("home/jobs/failures.txt"), "");
}

#[test]
fn a_mistake_in_the_jobs_stops_all_of_them_and_alerts_once() {
    let good =
        "on_failure = \"bin/alert\"\n[good]\nschedule = \"every 60m\"\nrun = \"touch ran\"\n";
    let bench = Bench::installed(good);
    bench.write(
        "home/jobs/jobs.toml",
        &format!("{good}[bad]\nschedule = \"Mun 05:00\"\nrun = \"true\"\n"),
    );
    bench.last_checked("2026-01-05T00:00:00Z");
    assert!(bench.fails(&["tick"]).contains("[bad]"));
    assert!(bench.fails(&["tick"]).contains("[bad]"));
    let alerts = bench.read("home/jobs/failures.txt");
    assert_eq!(alerts.matches("jobs.toml: No jobs will run").count(), 1);
    assert!(alerts.contains("[bad]"), "{alerts}");
    assert!(bench.fails(&["status"]).contains("[bad]"));
    assert!(
        bench
            .fails(&["install", "jobs/jobs.toml"])
            .contains("[bad]")
    );
    assert!(!bench.path("home/jobs/ran").exists());
    bench.write("home/jobs/jobs.toml", good);
    bench.ok(&["tick"]);
    assert!(bench.path("home/jobs/ran").exists());
    bench.write("home/jobs/jobs.toml", "[unfinished");
    bench.fails(&["tick"]);
    let alerts = bench.read("home/jobs/failures.txt");
    assert_eq!(alerts.matches("jobs.toml: No jobs will run").count(), 2);
}

const DAILY: &str = "schedule = \"every 1440m\"\nrun = \"echo ran >> $JETHRO_JOB\"\n";

#[test]
fn a_time_it_cannot_read_never_holds_up_other_jobs() {
    const STARTED: &str = "due_at, started_at, folder, log";
    const ENDED: &str = "started_at, folder, log, result, summary, finished_at";
    for (problem, columns, values) in [
        ("a due time that can't be read, `soon`.", "due_at", "'soon'"),
        ("a due time that can't be read, ``.", "due_at", "''"),
        (
            "a start time that can't be read, `soon`.",
            STARTED,
            "'2026-01-06T00:00:00Z', 'soon', '/f', '/l'",
        ),
        (
            "an end time that can't be read, `soon`.",
            ENDED,
            "'2026-01-06T00:00:00Z', '/f', '/l', 'ok', 'Fine', 'soon'",
        ),
    ] {
        let bench = Bench::installed(&format!("[hurt]\n{DAILY}[well]\n{DAILY}"));
        bench.change(&format!(
            "INSERT INTO runs (job, {columns}) VALUES ('hurt', {values});
             CREATE TABLE before AS SELECT * FROM runs;"
        ));
        let problem = format!("hurt: run 1 has {problem}");
        let check = |runs: &str| {
            let tick = bench.call(&["tick"]);
            assert_eq!((tick.code, tick.err.trim_end()), (0, problem.as_str()));
            assert!(bench.ok(&["status"]).contains(&problem));
            bench.ok(&["history", "hurt"]);
            let ran = ["hurt", "well"].map(|job| bench.read(&format!("home/jobs/{job}")));
            assert_eq!(ran, [runs, runs], "{problem}");
        };
        check("");
        bench.last_checked("2026-01-05T00:00:00Z");
        check("ran\n");
        check("ran\n");
        let unchanged = "SELECT count(*) FROM (SELECT * FROM runs INTERSECT SELECT * FROM before)";
        let database = Connection::open(bench.path("data/jethro.db")).unwrap();
        let unchanged: u32 = database.query_row(unchanged, [], |row| row.get(0)).unwrap();
        assert_eq!(unchanged, 1, "{problem}");
    }
}

#[test]
fn after_a_last_check_it_cannot_read_each_job_carries_on_from_its_last_run() {
    let bench = Bench::installed(&format!("[ran]\n{DAILY}[missed]\n{DAILY}[new]\n{DAILY}"));
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    bench.change(
        "DELETE FROM runs WHERE job = 'new';
         UPDATE runs SET due_at = '2026-01-06T00:00:00Z', started_at = '2026-01-06T00:00:00Z'
           WHERE job = 'missed';",
    );
    bench.last_checked("soon");
    let problem = "The schedule has a last check that can't be read, `soon`.";
    assert!(bench.ok(&["status"]).contains(problem));
    let tick = bench.call(&["tick"]);
    assert_eq!((tick.code, tick.err.trim_end()), (0, problem));
    assert_eq!(bench.call(&["tick"]).err, "");
    for (job, runs) in [("ran", 1), ("missed", 2), ("new", 1)] {
        assert_eq!(
            bench.read(&format!("home/jobs/{job}")).lines().count(),
            runs,
            "{job}"
        );
    }
}

#[test]
fn installing_again_replaces_the_schedule() {
    let bench = Bench::new();
    bench.write("home/crontab", "0 1 * * * mine\n");
    bench.ok(&["install", "jobs/jobs.toml"]);
    bench.ok(&["install", "jobs/jobs.toml", "--every", "15m"]);
    if cfg!(target_os = "macos") {
        assert!(bench.read("home/loaded").contains("<integer>900</integer>"));
    } else {
        let crontab = bench.read("home/crontab");
        let lines: Vec<&str> = crontab.lines().collect();
        assert_eq!(lines.len(), 2, "{crontab}");
        assert_eq!(lines[0], "0 1 * * * mine");
        assert!(lines[1].starts_with("*/15 * * * * "));
    }
    bench.ok(&["uninstall"]);
    assert!(!bench.path("home/loaded").exists());
    assert_eq!(bench.read("home/crontab"), "0 1 * * * mine\n");
}

#[test]
fn agents_never_get_the_home_or_data_folder() {
    let bench = Bench::new();
    bench.write("home/jobs.toml", "");
    assert!(
        bench
            .fails(&["install", "jobs.toml"])
            .contains("home folder")
    );
    assert!(bench.fails(&["status"]).contains("No jobs are installed"));

    bench.program("home/.local/bin/claude", WRITER);
    for path in ["$HOME", "$HOME/../data"] {
        let run = format!("echo hi | jethro agent claude --read {path}");
        bench.write(
            "home/jobs/jobs.toml",
            &format!("[nosy]\nschedule = \"every 60m\"\nrun = \"{run}\"\n"),
        );
        bench.ok(&["install", "jobs/jobs.toml"]);
        assert!(
            bench
                .fails(&["run", "nosy"])
                .contains("An agent can't read")
        );
    }
    assert_eq!(bench.read("home/calls"), "");
}

#[test]
fn a_job_that_hits_a_usage_limit_runs_again_when_it_resets() {
    let bench = Bench::installed(
        "on_failure = \"bin/alert\"\n[brief]\nschedule = \"every 60m\"\nrun = \"echo ran >> runs; echo hi | jethro agent claude\"\n[gives-up]\nschedule = \"every 60m\"\nrun = \"echo hi | jethro agent claude || exit 1\"\n",
    );
    let hour_from_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    bench.program(
        "home/.local/bin/claude",
        &format!(
            "#!/bin/sh\necho '{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":{hour_from_now}}}}}'\nexit 1\n"
        ),
    );
    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    let alerts = bench.read("home/jobs/failures.txt");
    let alert = |job: &str| alerts.lines().find(|line| line.starts_with(job)).unwrap();
    assert!(
        alert("brief:").contains("hit its usage limit, which resets ")
            && alert("brief:").contains(" brief runs again "),
        "{alerts}"
    );
    assert!(!alert("gives-up:").contains("runs again"), "{alerts}");
    assert!(bench.ok(&["history", "brief"]).starts_with("Runs again "));

    bench.last_checked("2026-01-05T00:00:00Z");
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/runs"), "ran\n");

    bench.program("home/.local/bin/claude", WRITER);
    bench.change(
        "UPDATE runs SET due_at = '2026-01-06T00:00:00Z' WHERE job = 'brief' AND started_at IS NULL",
    );
    bench.ok(&["tick"]);
    bench.ok(&["tick"]);
    assert_eq!(bench.read("home/jobs/runs"), "ran\nran\n");
    assert!(bench.ok(&["history", "brief"]).contains("Wrote it"));
}

#[test]
fn an_agent_is_found_and_works_on_the_scripts_path() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.path("home/.node/bin")).unwrap();
    bench.program("home/.node/bin/claude", WRITER);
    bench.write(
        "home/jobs/jobs.toml",
        "[brief]\nschedule = \"every 60m\"\nrun = \"PATH=$HOME/.node/bin:relative:$PATH; echo hi | jethro agent claude\"\n",
    );
    bench.ok(&["install", "jobs/jobs.toml"]);
    bench.ok(&["run", "brief"]);
    let node = bench.path("home/.node/bin").display().to_string();
    let env = bench.read("home/agent-env");
    assert!(env.contains(&format!("PATH={node}:/")), "{env}");
    let calls = bench.read("home/calls");
    assert!(calls.contains(&format!("Read(/{node}/**)")), "{calls}");
}

#[test]
fn an_agent_says_why_it_failed_and_works_only_inside_a_job() {
    let bench = Bench::installed(
        "[brief]\nschedule = \"every 60m\"\nrun = \"echo hello | jethro agent codex\"\n",
    );
    assert!(bench.fails(&["agent", "codex"]).contains("inside a job"));
    assert!(
        bench
            .fails(&["run", "brief"])
            .contains("Codex isn't installed, or its folder isn't on the script's PATH.")
    );
    bench.program(
        "home/.local/bin/codex",
        "#!/bin/sh\necho '{\"type\":\"turn.failed\",\"error\":{\"message\":\"You have hit your usage limit.\"}}'\nexit 1\n",
    );
    let error = bench.fails(&["run", "brief"]);
    assert_eq!(error.trim_end(), "brief failed: Codex hit its usage limit.");
    assert!(!bench.ok(&["history", "brief"]).contains("Runs again"));
    bench.write(
        "home/jobs/jobs.toml",
        "[brief]\nschedule = \"every 60m\"\nrun = \"echo hello | jethro agent codex; echo exited $?\"\n",
    );
    assert!(bench.ok(&["run", "brief"]).contains("exited 3"));
}
