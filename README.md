# Jethro

Hand routine work to AI agents that run on a schedule on your own computer, and hear back only about what needs you.

Each job is a Markdown file in a folder you keep in Git: when it runs, what done means, and what the agent should do. Jethro starts it on time, with Claude Code or Codex, in the operating system's sandbox, so the agent's shell can write only its own folder, reach no network and read none of your keys. Anything that touches the outside world goes through a short list of commands you wrote, which Jethro runs for the agent. A second agent that didn't write the work reviews it before it's published. Anything that would contact someone or spend money waits for you to approve that exact action. Each morning, one report says what ran, what broke and what's waiting on you.

It's for macOS and Linux.

The name is Jethro's advice to Moses in Exodus 18:22: "Let them judge the people at all seasons: and it shall be, that every great matter they shall bring unto thee, but every small matter they shall judge: so shall it be easier for thyself."

**Status:** early. It runs jobs on Claude Code and Codex on macOS. The Linux pieces are built and tested, but no real job has run on Linux yet. [docs/spec.md](docs/spec.md) describes how it works.

## Install

Download the archive for your platform from [Releases](https://github.com/zhamann/jethro/releases), and put `jethro` somewhere on your `PATH`, such as `~/.local/bin`. Or build it with `cargo install --git https://github.com/zhamann/jethro`.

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

[sample/](sample) is a complete made-up jobs folder.

## License

Licensed under either the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.
