# How Jethro works

Jethro is cron for AI agents. It runs your scripts on a schedule on a machine you control and lets them call Claude Code or Codex in a sandbox, under the sign-in you already have, so it needs no API key. It shows the tokens each run used and tells you when one breaks.

**Jethro does only what a script can't do for itself or can't be trusted to get right.** Everything else belongs in the script.

## Jobs

Jobs are listed in one file, `jobs.toml`:

```toml
on_failure = "bin/alert"
limit = "2h"
keep = "90d"

[weekly-brief]
schedule = "Mon 05:00"
run = "news/run"

[backup-check]
schedule = "daily 08:00, 20:00"
run = "bin/backups --newest"
limit = "5m"
```

A job's name is lowercase words joined by hyphens. `run` is a shell command, run from the folder that holds `jobs.toml`. Everything else is optional:

| Setting | Does |
|---|---|
| `on_failure` | A command to run when a job fails. |
| `at_once` | How many jobs the schedule may run at the same time. Without it, there's no limit. |
| `limit` | How long a job may run before it's ended and counts as failed. At the top of the file it applies to every job, and a job can set its own. Without one, a stuck job never ends, so it never runs again. Time the computer spends asleep doesn't count. |
| `keep` | How long to keep each run's files and logs. `jethro history` still lists a run after they're deleted. Without it, they're kept forever. |

A length of time is a number and `s`, `m`, `h` or `d`, like `90s` or `30d`.

A mistake anywhere in the file stops every job, so a typo can't quietly unschedule one. `jethro status` shows the error, and the schedule runs the last `on_failure` it read from the file, once each time the file breaks.

## Schedules

```
Mon, Thu 01:00
daily 08:00, 20:00
first Sun 01:45
every 305m
```

A schedule is a list of days, or `daily`, followed by one or more times. `first` to `fourth` before a day means that weekday's first to fourth occurrence in the month. `every Nm` repeats at a fixed interval, counted from 2026-01-01T00:00Z.

Times are the computer's own. When the clocks change, a time that happens twice runs once, at the first, and a time that's skipped runs an hour later on the new clock.

## Commands

| Command | Does |
|---|---|
| `jethro install PATH [--every 5m]` | Turn the schedule on, using the `jobs.toml` at PATH. `--every` sets how often to check for due jobs, in minutes that divide evenly into an hour. Installing again replaces both. The file needs a folder of its own, since agents can read that folder. |
| `jethro uninstall` | Turn the schedule off and end any running job. |
| `jethro run NAME` | Run one job now, in your terminal. |
| `jethro status` | Show whether the schedule is on, what's running, and each job's last result and next run. |
| `jethro history NAME` | Show a job's latest 20 runs: when each started, how long it took, its result, the models and tokens it used, and where its files and log are. |
| `jethro usage [--days 7]` | Show the tokens each job's agents used, by model. |
| `jethro agent APP [PROMPT]…` | Start a sandboxed agent from a script. See [agents](#agents). |

An error is one readable sentence on stderr, with exit code 1, or 2 when the command was typed wrong.

Tokens in are the ones the model read for the first time, cached are the ones it reread from its cache, which cost much less, and out are the ones it wrote. Only agents started with `jethro agent` are counted, and one that was stopped before it finished counts as zero.

## The schedule

`jethro install` has the operating system run `jethro tick`, a hidden command, at each interval: through a launchd agent on macOS, and through a marked line in your crontab on Linux.

Each tick starts the jobs that came due since the last one. They run at the same time, up to `at_once` of them, and the rest wait their turn in the order they came due. The tick lasts as long as they do and keeps checking for due jobs, and any other tick exits at once.

A job never overlaps itself: if it's still running when it comes due again, it runs once more when it finishes. Different jobs can overlap, so two that change the same files need a lock between them, or `at_once = 1`. A job that came due while the computer was asleep runs once when it wakes.

If a time in the database is damaged, only its own job is affected. `jethro status` and each check's log name the run and what's wrong, and Jethro leaves the record as it is:

- A waiting run whose time can't be read is skipped, and the job runs at its next scheduled time.
- An unfinished run that can't be read is never started again or closed.
- A usage limit reset that can't be read counts as one the app never gave.
- If the time of the last check itself can't be read, each job carries on from its newest run that can be, or waits for its next scheduled time without one. That check then records its own time over the damaged one.

## Runs

Every script gets the same small environment, whether the schedule or a person started it, so a job that works when you try it also works at night: `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, a `PATH` of the folder Jethro is in, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin` and the system folders, `JETHRO_JOB` with the job's name, and `JETHRO_RUN` with the path of a new folder for this run's files.

The exception is macOS's protected folders: a scheduled job can't read `~/Documents`, `~/Desktop` or `~/Downloads`, though the same job may when you run it from your terminal. Keep the jobs folder, and the files your jobs use, somewhere else.

Exit code 0 means the run worked, and anything else means it failed. The last line it printed is its summary. Anything it left running is ended with it.

Jethro's data folder is `~/Library/Application Support/jethro` on macOS and `~/.local/share/jethro` on Linux, or `--data DIR`. It holds a SQLite database of runs, each run's folder at `runs/NAME/YYYYMMDD-HHMMSS`, and each run's log, which is kept where agents can't write.

When a scheduled run fails, including one that was killed, Jethro runs `on_failure` with that run's environment and its summary on stdin. When `jobs.toml` is broken, there's no run, so `JETHRO_JOB` is `jobs.toml`, `JETHRO_RUN` isn't set, and stdin is the error. `on_failure` gets ten minutes.

## Agents

`jethro agent` starts Claude Code or Codex in the run's folder, waits for it, and prints its final answer:

```sh
#!/bin/sh
set -e
bin/feeds > "$JETHRO_RUN/posts.json"
jethro agent claude --session writer news/write.md
if ! bin/check "$JETHRO_RUN/brief.md" > "$JETHRO_RUN/problems.txt"; then
  jethro agent claude --session writer news/fix.md
  bin/check "$JETHRO_RUN/brief.md"
fi
bin/publish "$JETHRO_RUN/brief.md"
```

`PROMPT` is one or more files, joined in order, followed by anything on stdin.

| Flag | Does |
|---|---|
| `--session NAME` | Carry on the conversation that an earlier call in this run started under the same name. Without it, each call is a fresh agent. |
| `--model MODEL` | Use this model instead of the app's default. |
| `--effort LEVEL` | How hard the model thinks, in the app's own words, such as `low` or `high`. |
| `--read PATH` | Let the agent read this too. Repeat for each. |
| `--web` | Let the agent search and read the web. |

The agent runs in the app's own sandbox, and doesn't start if the sandbox can't. Inside it, the agent:

- can write only to the run's folder and the system's temporary folders;
- can read only those, the folder that holds `jobs.toml`, the installed tools, the folders on the script's `PATH` and what `--read` names, so keys belong outside all of them. `--read` refuses a folder that holds your home folder or Jethro's data folder;
- has no network in its shell, and can't search or read the web without `--web`. A page it reads can mislead it into sending what it can read to someone else, so give an agent the web or something private, not both;
- gets none of the script's own variables except `PATH`;
- can't use the connectors, plugins or browser that your account or settings give the app.

`jethro agent` looks for the app on the script's `PATH`, so a script whose app or tools are somewhere else, such as a Node version manager's folder, adds that folder first. A tool that's only a link there also needs the folder it links to:

```sh
node="$HOME/.nvm/versions/node/v24.0.0"
export PATH="$node/bin:$PATH"
jethro agent claude --read "$node" news/write.md
```

The script itself isn't sandboxed. It should treat what an agent wrote as text to check or publish, and never run it, because a page the agent read may have misled it.

If the app fails or is signed out, `jethro agent` says so and exits 1.

If the app hit a usage limit, `jethro agent` exits 3. When a scheduled run also exits 3, as a script with `set -e` does, it counts as failed, and Jethro runs the job again a minute after the limit resets. The script starts over, so one that shouldn't repeat what it already did checks for that, or exits 1 to stay failed. Until then, the job doesn't run when it comes due. If the app didn't say when its limit resets, the job waits for its next time as usual.

A script can also try the other app:

```sh
jethro agent claude news/write.md || {
  [ $? -eq 3 ] || exit 1
  jethro agent codex news/write.md
}
```
