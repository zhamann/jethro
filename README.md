# Jethro

Jethro is cron for AI agents. It runs your scripts on a schedule on a machine you control and lets them call Claude Code or Codex in a sandbox, under the sign-in you already have, so it needs no API key. It shows the tokens each run used and tells you when one breaks.

![Jethro in a terminal with made-up jobs. jethro status lists each job's last result and next run, with one failed backup check. jethro history shows one run's time, tokens, files and log. jethro usage totals the week's tokens by job and model](https://raw.githubusercontent.com/zhamann/jethro/main/docs/screenshots/status.webp)

A job is a script. Where it needs judgment, it calls `jethro agent`, which starts Claude Code or Codex in a sandbox, waits, and prints the answer. The script does the rest: fetching, checking, publishing. Nothing about how you work is built in, so a review, an approval or a retry is a few lines you write the way you like them.

It's a command-line tool for macOS and Linux, written in Rust. Run it on your laptop for jobs that need what's on it, or on an always-on Mac or Linux server so jobs run while the laptop's shut.

## Install

On a Mac or Linux:

```sh
mkdir -p ~/.local/bin
curl -fsSL "https://github.com/zhamann/jethro/releases/latest/download/jethro-$(uname -s)-$(uname -m).tar.gz" |
  tar -xz -C ~/.local/bin jethro
```

Make sure `~/.local/bin` is on your `PATH`. The same command upgrades Jethro later. With [Rust](https://rustup.rs), you can run `cargo install jethro` instead.

You also need [Claude Code](https://code.claude.com/docs) or [Codex](https://developers.openai.com/codex) installed and signed in on the machine that runs the jobs. Jethro starts them under your own sign-in, so it needs no API key, even on a server.

## A first job

Make a folder for your jobs, and list them in `jobs.toml`. On a Mac, keep it out of Documents, Desktop and Downloads, which scheduled jobs can't read.

```toml
on_failure = "bin/alert"   # told when a job fails or this file breaks
limit = "2h"               # so a stuck job doesn't run forever
keep = "90d"               # then a run's files and logs are deleted

[weekly-brief]
schedule = "Mon 05:00"
run = "news/run"
```

`news/run` is an ordinary script:

```sh
#!/bin/sh
set -e
bin/feeds > "$JETHRO_RUN/posts.json"
jethro agent claude news/write.md
bin/publish "$JETHRO_RUN/brief.md"
```

Try it, then turn the schedule on:

```sh
jethro install ~/jobs/jobs.toml   # checks for due jobs every five minutes
jethro run weekly-brief           # run it now, in your terminal
jethro status                     # last results and next runs
jethro history weekly-brief       # each run's result, time, tokens, files and log
jethro usage                      # tokens each job used this week
```

`jethro usage` totals the tokens by job and model, so you can see which job is using them:

```
Tokens agents used in the last 7 days, most first:

JOB           MODEL              RUNS  IN      CACHED   OUT
weekly-brief  claude-sonnet-5-5  1     85,278  412,906  5,345
```

## A coding job

An agent can work on your code too. [sample/code](sample/code) has one add a missing test every Saturday and open a pull request:

```sh
#!/bin/sh
set -e
repo="$PWD/repos/calculator.git"
git -C "$repo" fetch --quiet origin main
base=$(git -C "$repo" rev-parse FETCH_HEAD)
mkdir "$JETHRO_RUN/code"
git -C "$repo" archive "$base" | tar -x -C "$JETHRO_RUN/code"
jethro agent claude code/task.md > "$JETHRO_RUN/summary.md"
code/propose "$repo" "$base" "$JETHRO_RUN/code" "$JETHRO_RUN/summary.md"
```

The agent gets a copy of the code and runs the tests itself, inside its sandbox. The script never runs what the agent wrote. `code/propose` commits it from a clone the agent can't change, refuses anything outside `tests/`, and leaves the merge to you. Make that clone once, in your jobs folder:

```sh
git clone --bare https://github.com/you/calculator.git repos/calculator.git
```

[sample/](sample) is a complete made-up jobs folder, which also has a script that checks an agent's writing and sends it back to fix what's wrong. [docs/spec.md](docs/spec.md) describes everything Jethro does.

## What an agent can touch

The agent works in a new folder made for that run, and can write nowhere else but the system's temporary folders. It can read your jobs folder, installed tools and whatever `--read` names, but not the rest of your home folder. Its shell has no network, and it can search and read the web only if the script passes `--web`. If the sandbox can't start, neither does the agent.

Your script isn't sandboxed. Treat what an agent wrote as text to check or publish, and never run it, because a page it read may have misled it.

## How it compares

**Cron or launchd with `claude -p`** starts an agent on time, and the rest is yours to build. Jethro adds the sandbox, a run that catches up after the computer slept, no job overlapping itself, another try once a usage limit resets, and a record of every run with the tokens it used.

**Scheduled tasks in the [Claude](https://code.claude.com/docs/en/desktop-scheduled-tasks) and [ChatGPT](https://developers.openai.com/codex/app/automations) desktop apps** are quicker to set up, and the better choice for a prompt you'd like repeated. Jethro is for work that's part script and part agent, and it can move between Claude Code and Codex.

**Cloud scheduled tasks** run on the provider's machines, with only what you give them there. Jethro runs on a machine of yours, laptop or server, with the files, tools and sign-ins it keeps between runs.

**GitHub Actions on a schedule**, with Claude's or Codex's action, runs a script and an agent on a fresh machine each time, and suits work that lives in one repository. Jethro's agent gets none of the script's variables but `PATH`, so it can't reach the keys the script uses to fetch and publish.

## The name

The name comes from Jethro's advice to Moses in Exodus 18:22: "Let them judge the people at all seasons: and it shall be, that every great matter they shall bring unto thee, but every small matter they shall judge: so shall it be easier for thyself."

## Author

Built by [Zac Hamann](https://zhamann.com), with a [write-up](https://zhamann.com/projects/jethro/) of how it's built. Zac also makes [jericho](https://github.com/zhamann/jericho), which is a Mac menu bar to-do list that coding agents fill in, [goshen](https://github.com/zhamann/goshen), which deploys web apps to your own server, [yehi](https://github.com/zhamann/yehi), which renders video from JSON on the GPU, [beka](https://github.com/zhamann/beka), which keeps household finances for an AI agent, and [manna](https://github.com/zhamann/manna), a self-hosted recipe app.

## License

Licensed under either the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.
