# Jethro

Jethro is an open-source scheduler for AI agents. It runs Claude Code and Codex jobs on a schedule on your own computer, and you hear back only about what needs you.

Each job is a Markdown file in a folder you keep in Git: when it runs, what done means, and what the agent should do. Jethro starts it on time, with Claude Code or Codex, in the operating system's sandbox, so the agent's shell can write only its own folder, reach no network and read none of your keys. Anything that touches the outside world goes through a short list of commands you wrote, which Jethro runs for the agent. A second agent that didn't write the work reviews it before it's published. Anything that would contact someone or spend money waits for you to approve that exact action. Each morning, one report says what ran, what broke and what's waiting on you.

It's a command-line tool for macOS and Linux, written in Rust.

The name is Jethro's advice to Moses in Exodus 18:22: "Let them judge the people at all seasons: and it shall be, that every great matter they shall bring unto thee, but every small matter they shall judge: so shall it be easier for thyself."

**Status:** early. It runs jobs on Claude Code and Codex on macOS. The Linux pieces are built and tested, but no real job has run on Linux yet. [docs/spec.md](docs/spec.md) describes how it works.

## What it's for

Jethro suits work that comes around again and that you'd otherwise start by hand: a weekly brief on the releases you follow, nightly dependency updates, a first draft of a recurring post, a check that last night's backups ran. You write down once what done means, and each run is held to it.

## Install

Download the archive for your system from the [latest release](https://github.com/zhamann/jethro/releases/latest) (macOS on Apple silicon, Linux on x86_64 or arm64), check it against its `.sha256` file, and put `jethro` somewhere on your `PATH`, such as `~/.local/bin`. Or build it with [Rust](https://rustup.rs):

```sh
cargo install --git https://github.com/zhamann/jethro
```

You also need [Claude Code](https://code.claude.com/docs) or [Codex](https://developers.openai.com/codex) installed and signed in. Jethro starts them under your own sign-in, so it doesn't need an API key of its own.

Then make a jobs folder, check your setup, and start the schedule:

```sh
jethro init ~/jobs                # a jobs folder with an example job, registered
jethro check                      # apps signed in, sandbox, secrets, every job's needs
jethro install                    # runs `jethro tick` every five minutes
jethro run example --wait         # try a job now; until it's live, it only rehearses
jethro live example               # switch it on
jethro status --format markdown   # the report
```

`jethro search "<task>"` finds the command for anything else, and `jethro schema <command>` shows its fields.

## A job

```markdown
---
id: weekly-brief
app: claude
schedule: Mon 05:00
late_after: 4h
done_when: this week's brief is in the archive
evidence: file
approval: none
commands: [feeds, publish]
prepare: bin/feeds digest
review: review.md
---
# Weekly brief

Read the posts `prepare` listed and write a brief of under 300 words...
```

Change `app: claude` to `app: codex` and the same job runs on Codex. [sample/](sample) is a complete made-up jobs folder.

## How it compares

**Cron or launchd with `claude -p`** starts an agent on time, and that's all it does. Jethro also sandboxes the agent, hands it only the commands you declared, has its work reviewed, notices when a run is late or never finished, and runs a slot missed while the computer slept, unless it's already too late to be useful.

**Scheduled tasks in the [Claude](https://code.claude.com/docs/en/desktop-scheduled-tasks) and [ChatGPT](https://developers.openai.com/codex/app/automations) desktop apps** are quicker to set up, and the better choice for a prompt you'd like repeated. Local ones run only while the app is open, and each belongs to the app you made it in. Jethro's schedule belongs to the operating system, and its jobs are files in Git that can move between Claude Code and Codex.

**Cloud scheduled tasks** run while your computer is off, which Jethro can't do. Jethro is for work that needs the files, tools and sign-ins on your own machine.

## Questions

**Does my computer have to be on?** Yes, and awake. A job missed while it slept starts soon after it wakes, unless the job's `late_after` has passed. Then the report lists it as late.

**Can an agent send an email or spend money without me?** Not if you mark the command that does it as `contact`. An agent can only propose a `contact` command, and it runs when you approve that exact action with `jethro approve`.

**What happens when a run fails?** The report says so, and it stays failed until you start it again. Jethro doesn't retry on its own, because a retry loop can burn a night's usage allowance.

**Can I try a job without it changing anything?** Yes. A job starts switched off, and running it by hand is a rehearsal in which commands that change something refuse to run.

## License

Licensed under either the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.
