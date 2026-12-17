# Jethro

Jethro is cron for AI agents. It runs your scripts on a schedule on your own computer, gives them a safe way to call Claude Code or Codex, shows what each run cost, and tells you when one breaks.

A job is a script. Where it needs judgment, it calls `jethro agent`, which starts Claude Code or Codex in a sandbox, waits, and prints the answer. The script does the rest: fetching, checking, publishing. Nothing about how you work is built in, so a review, an approval or a retry is a few lines you write the way you like them.

It's a command-line tool for macOS and Linux, written in Rust.

The name is Jethro's advice to Moses in Exodus 18:22: "Let them judge the people at all seasons: and it shall be, that every great matter they shall bring unto thee, but every small matter they shall judge: so shall it be easier for thyself."

**Status:** early. It runs real jobs on macOS. On Linux it passes its tests, but nobody has run it for real there yet.

## Install

You need [Rust](https://rustup.rs), and [Claude Code](https://code.claude.com/docs) or [Codex](https://developers.openai.com/codex) installed and signed in. Jethro starts them under your own sign-in, so it needs no API key.

```sh
cargo install --git https://github.com/zhamann/jethro
```

## A first job

Make a folder for your jobs, and list them in `jobs.toml`:

```toml
on_failure = "bin/alert"   # told when a job fails or this file breaks
limit = "2h"               # so a stuck job can't hold up the rest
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

[sample/](sample) is a complete made-up jobs folder, with a script that checks the agent's work and sends it back to fix what's wrong. [docs/spec.md](docs/spec.md) describes everything Jethro does.

## What an agent can touch

The agent works in a new folder made for that run, and can write nowhere else but the system's temporary folders. It can read your jobs folder, installed tools and whatever `--read` names, but not the rest of your home folder. It can search and read the web, but its shell has no network. If the sandbox can't start, neither does the agent.

Your script isn't sandboxed. Treat what an agent wrote as text to check or publish, and never run it, because a page it read may have misled it.

## How it compares

**Cron or launchd with `claude -p`** starts an agent on time, and the rest is yours to build. Jethro adds the sandbox, a run that catches up after the computer slept, one job at a time, and a record of every run with the tokens it used.

**Scheduled tasks in the [Claude](https://code.claude.com/docs/en/desktop-scheduled-tasks) and [ChatGPT](https://developers.openai.com/codex/app/automations) desktop apps** are quicker to set up, and the better choice for a prompt you'd like repeated. Jethro is for work that's part script and part agent, and it can move between Claude Code and Codex.

**Cloud scheduled tasks** run while your computer is off, which Jethro can't do. Jethro is for work that needs the files, tools and sign-ins on your own machine.

## License

Licensed under either the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.
