# How Jethro works

This is the design for `jethro`, a command-line tool that runs scheduled AI agent jobs on your own computer. It's written before the code so the code has something to be checked against. When the two disagree, one of them is wrong, and the pull request that changes the behavior changes this file too.

## Why this exists

Desktop AI apps can run scheduled tasks, but a task there is a chat with a timer on it. It runs with whatever access the app has, nobody checks its work, it can't tell you it's waiting on you, and when it fails you find out by noticing that nothing happened.

Jethro treats a scheduled agent the way you'd treat a capable person you've handed routine work. The job is written down, in a file you keep in Git. The agent works at its own desk: an operating-system sandbox limits its shell to one folder, with no network and no access to your keys. Anything that reaches the outside world goes through a command you wrote, which Jethro runs for the agent. A second agent that didn't write the work reviews it before it's published. Anything that contacts someone or spends money waits until you approve that exact action. Each morning, one report says what ran, what broke and what's waiting on you.

It runs Claude Code and Codex, on macOS and Linux.

## Where things live

Jethro keeps three kinds of thing apart, because each has a different owner and a different lifetime.

- **What a job is** lives in files you own: a **jobs folder** of `AUTOMATION.md` files, the commands they use, and the rules every run starts with. You write these, review them in diffs and keep them in Git. Jethro reads them and never changes them, except to create new ones when you ask, with `init` and `new`.
- **What happened** lives in one SQLite database: runs, results, asks, reviews, which jobs are switched on, and which scheduled times have run.
- **What agents produce** lives in run folders, one per run, beside the database: drafts, data, reports.

The database, run folders, logs, settings and secrets sit in Jethro's data folder: `--data DIR`, then `JETHRO_DATA`, then the platform's data folder (`~/Library/Application Support/jethro` on macOS, `~/.local/share/jethro` on Linux). Like every setting, it's read only in `main` and passed down. The data folder and every jobs folder must sit outside temporary folders, because both apps' sandboxes let the agent's shell write to those.

There's one Jethro per user, not one per project. You register jobs folders with `jethro add PATH`, and every job in every registered folder shares one schedule, one queue and one report. That matters because every job draws on the same Claude and Codex plans. Two copies of Jethro would each spend the same usage allowance without knowing about the other.

A jobs folder looks like this:

```
jethro.toml              the folder's commands, rules and private folders
RULES.md                 the limits every run starts with
bin/                     your commands: publishing, fetching, anything with side effects
news/weekly-brief/
  AUTOMATION.md          one job: header, then instructions
  review.md              what its reviewer checks
```

Every `AUTOMATION.md` under a registered folder is a job, except under a hidden folder, `templates/`, `node_modules/` or `target/`. Job ids are unique across all registered folders.

## Settings

`config.toml` in the data folder holds what's true for every job:

```toml
timezone = "America/Chicago"         # for schedules that don't name one; defaults to the system's
skills = ["~/.agents/skills"]        # where a job's `skills` are found, each as NAME/SKILL.md
path = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
keep_env = ["SSH_AUTH_SOCK"]         # passed through; every other variable is dropped
keep_runs = "30d"

[apps.claude]
model = "claude-sonnet-5-5"
review_model = "claude-opus-5-5"
at_once = 1                          # runs on this app at the same time

[apps.codex]
model = "..."
review_model = "..."
at_once = 1

[review]
app = "claude"                       # the default reviewer; a job's `reviewer` overrides it
rounds = 6

[limits]
run = "4h"
prepare = "30m"
command = "30m"
```

Each jobs folder's `jethro.toml` holds what belongs to its jobs:

```toml
rules = ["RULES.md"]                 # opens every run's instructions
workdirs = ["notes"]                 # private folders that last between runs

[commands.feeds]
run = "bin/feeds"
summary = "Print the newest posts from the feeds in feeds.toml as JSON."
effect = "read"

[commands.publish]
run = "bin/publish"
summary = "Publish the run's approved brief.md to the newsletter archive."
effect = "change"
secrets = { ARCHIVE_TOKEN = "archive-token" }

[commands.email]
run = "bin/email"
summary = "Send an email with the body in the given file."
effect = "contact"
secrets = { MAIL_TOKEN = "mail-token" }

[[checks]]
run = "bin/backups-fresh"
```

Every process Jethro starts gets the same small environment: `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `PATH` from `path`, the variables in `keep_env`, and Jethro's own (see [a run](#a-run)). Nothing leaks in from the shell or chat that happened to start it.

## Jobs

A job is a Markdown file. The header between the `---` lines is for Jethro, and everything after it is the agent's instructions:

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

## Goal
...
```

| Field | Meaning |
|---|---|
| `id` | Lowercase words joined by hyphens. It never changes, because history is filed under it. |
| `app` | `claude` or `codex` for an agent; `script` for a command with no model; `external` for a job something else starts, which Jethro only reports on. |
| `model` | Overrides the app's `model` for this job. |
| `schedule` | When it runs. See [schedules](#schedules). |
| `late_after` | How long after a scheduled time a run may still start, such as `4h` or `45m`. After that, a missed run is reported late instead of started. |
| `done_when` | What finished means, in words, for the person reading the report. |
| `evidence` | What proves it worked: `url`, `file` or `none`. See [results](#results). |
| `approval` | What a person must approve, in words, or `none`. |
| `commands` | The commands from `jethro.toml` this job's agent may use or, for `contact` commands, propose. |
| `prepare` | A command and its arguments, run before the agent starts. See [a run](#a-run). |
| `run` | A `script` job's command. Only `script` jobs have one, and they must. |
| `workdir` | A name from `workdirs`, for a job that keeps a private folder between runs. Without one, each run gets a fresh folder. |
| `skills` | Skill names the agent should load. |
| `review` | The reviewer's brief, relative to the job's folder. A job without one can't ask for a review. |
| `reviewer` | `claude` or `codex`, overriding `[review] app`. A different app from the job's makes a more independent reviewer. |
| `deliver` | A command that hands the result to a person. See [delivery](#delivery). |
| `quiet` | `true` to leave the job out of the report unless something went wrong. |

`prepare`, `run`, `deliver` and each command's `run` name a file inside the jobs folder. A `run` may instead start with `jethro`, for Jethro's own commands, such as `jethro ping claude`. Agents can't write to a jobs folder, so no agent can change what it later runs.

An unknown header line, a missing required field (`id`, `app`, `schedule`, `late_after`, `done_when`, `evidence`, `approval`), or a value outside its set makes the job invalid. One invalid job stops `list` and `tick` until it's fixed, because a typo that quietly unschedules a job is worse than a loud error.

The instructions are written for the agent and name abilities, such as "web search", rather than one app's tools, so a job can move between Claude and Codex by changing `app`.

### On and off

Whether a job runs on its schedule isn't part of what the job is, so it isn't in the header. `jethro live ID` switches a job on and `jethro off ID` switches it off. The database keeps when, and `list` shows each job's state. A new job, or one whose folder is registered on a new computer, starts off.

A job that's off still runs by hand with `jethro run ID`, as a rehearsal: its `change` commands refuse and nothing is delivered, so it can't change anything.

## Schedules

```
Mon, Thu 01:00
daily 08:00, 20:00
first Sun 01:45 Europe/London
every 305m
```

A day list (`Mon` to `Sun`, comma-separated) or `daily`, then one or more `HH:MM` times, then an optional IANA zone (default `timezone`). `first` to `fourth` before a single day means that weekday's first to fourth occurrence in the month, so `first Sun` is the first Sunday. A job runs at every listed time.

`every Nm` runs at a fixed interval of at least 30 minutes, counted from 2026-01-01T00:00Z, so its slots don't depend on when it was switched on.

Daylight-saving changes follow the wall clock. A time that happens twice runs once, at its first occurrence. A time that doesn't exist, such as 02:30 on a spring-forward night, runs when it would have under the old offset, an hour later on the new clock.

The schedule module's tests hold worked cases, including these, all in America/Chicago:

| Schedule | At | Latest slot | Next slot |
|---|---|---|---|
| `daily 02:30` | 2026-03-08 03:00 CDT | 2026-03-07 02:30 CST | 2026-03-08 03:30 CDT |
| `daily 01:30` | 2026-11-01 01:30 CST (second 01:30) | 2026-11-01 01:30 CDT | 2026-11-02 01:30 CST |
| `first Sun 01:45` | 2026-12-07 08:00 CST | 2026-12-06 01:45 CST | 2027-01-03 01:45 CST |
| `fourth Fri 23:30` | 2027-02-28 22:00 CST | 2027-02-26 23:30 CST | 2027-03-26 23:30 CDT |
| `every 305m` | 2026-12-07 08:00 CST | 2026-12-07 14:00Z | 2026-12-07 19:05Z |

Rejected: `every 29m`, `Mon 9:00`, `fifth Mon 01:00`, `daily 25:00`, `Mon,Thu 01:00`, `Mun 01:00`, `weekly 01:00`.

## The tick

`jethro install` sets up one schedule in the operating system that runs `jethro tick` every five minutes: a launchd agent on macOS, and a systemd user timer on Linux (with `Persistent=true`, and lingering on so it runs while you're logged out). `jethro uninstall` removes it.

Each tick:

1. records a heartbeat, so the report can tell when the computer was off or the tick stopped;
2. reads every job, and for each live job that isn't `external`, finds its latest slot;
3. claims each slot that's after the job went live and after its schedule last changed, isn't past `late_after`, and hasn't run;
4. starts claimed jobs, oldest slot first, while their app has fewer than `at_once` runs going. The rest wait for a later tick, and a job that waits past `late_after` is reported late.

Claiming a slot and starting its run happen in one database transaction, so two ticks can't start the same slot and a crash can't start it twice. A slot missed while the computer was asleep still starts on the next tick, until it's late. Nothing is retried by itself: a failed run waits for a person, who can start it again with `jethro run ID`.

Changing a job's `schedule` or switching it on starts it fresh. No slot from before the change is owed, so none runs late or shows as missed.

## A run

`jethro run ID` starts one in the background, from the tick or by hand, in its own process group and session so that closing the terminal or chat that started it doesn't end it. Then:

1. It refuses if the job is already running.
2. It makes the run's folder, `runs/ID/YYYYMMDD-HHMMSS/` in the data folder (or uses the job's `workdir`), and records the start with the SHA-256 of the job's file.
3. If the job has `prepare`, it runs it, with up to `[limits] prepare`. This is the deterministic first step: fetching data, choosing what to work on, writing the brief. What it prints opens the agent's instructions. If it prints nothing, it has settled the run itself and recorded the result, and no model starts. A job with nothing new to do costs nothing.
4. It starts the agent (or the `run` command), with up to `[limits] run`, and stores the full message the agent was given, so a change in results can be traced to a change in instructions.
5. When the agent ends or the limit passes, it ends the whole process group, so nothing the agent started keeps running.
6. It stores the token usage the app reported.
7. If nothing recorded a result, it records one: `waiting` if the app hit a usage limit (with the reset time when the app gave one), `failed` with "signed out" and the sign-in command if the app lost its login, `failed` with the time limit or exit code otherwise, and `failed: finished without recording a result` if the agent exited cleanly but said nothing. A `script` job with `evidence: none` is the exception: its exit code is its result, so a clean exit records `ok`.

Run folders and logs older than `keep_runs` are deleted; the database keeps every run's record.

Every command Jethro runs for a job gets `JETHRO_DATA`, `JETHRO_FOLDER` (the jobs folder), `JETHRO_JOB`, `JETHRO_RUN` (the run's folder) and `JETHRO_LIVE` (`1` or `0`).

### What the agent is told

One message, so the agent spends no turns finding its task: each file in `rules`, then

> # Your job: ID
>
> This run is unattended: nobody can answer a question or approve anything until it's over. Its instructions follow, from PATH; their links are relative to FOLDER. Your working folder is RUN. Its skills are SKILL PATHS.

then the job's instructions, then, if `prepare` printed anything, "Jethro has already run `PREPARE`:" and what it printed.

### What the agent can do

The agent's shell runs in the app's operating-system sandbox. It can write only its working folder, reach no network and read none of your secrets. It can search and read the web through the app's own web tools.

Everything else goes through **Jethro's tools**, which the app reaches over MCP. For each run, Jethro gives the app one server, `jethro serve --run RUN`, which the app starts outside the shell's sandbox. The run is fixed when Jethro starts the app, so the agent can't act as another job. The tools are:

| Tool | Does |
|---|---|
| `record` | Records the run's result. See [results](#results). |
| `ask` | Adds something for a person to decide, optionally with an action to run if they approve. See [asks](#asks). |
| `command` | Runs one of the job's `read` or `change` commands with the arguments given, and returns its exit code, output and errors. |
| `review` | Has a draft in the working folder independently reviewed. See [review](#review). |

This is the center of the design. The shell has no exceptions to its sandbox, so it can't write the database, reach the network or read a key. Anything that needs more goes through a short, named list of commands the person who owns the jobs folder wrote. Jethro runs them as that person, outside the sandbox, with a time limit, and only the ones the job declared. The agent's shell can still run `jethro list` or `jethro show`, but any `jethro` command that writes fails, because the sandbox won't let it write the database, and that includes starting its own `jethro serve`.

A command's `effect` says what it may do:

- **`read`** commands run whenever the job asks.
- **`change`** commands publish, edit or delete something. They refuse unless the job is live.
- **`contact`** commands send a message, submit a form, or spend money. An agent never runs one. It can only propose one in an ask, and it runs only when a person approves that exact ask.

### Secrets

A command lists the secrets it needs in `secrets`, mapping the environment variable it reads to the secret's name. Jethro keeps each secret as a file only you can read, in `secrets/` in the data folder, and passes it in that command's environment only. `jethro secret set NAME` stores one at a hidden prompt, `jethro secret list` shows names only, and `jethro secret delete NAME` removes one. Nothing prints a secret's value.

Secrets are files, not Keychain or Secret Service entries, because the sandbox has to keep them from the agent, and it can hide a folder but not a store. Claude Code's sandbox on macOS always lets the shell reach the Keychain, so a key kept there would be readable by every agent.

Agents get no secrets. A `prepare`, a script job's `run`, a `deliver` or a check gets the secrets of the declared command whose `run` is the same file, and none otherwise, so a brief that fetches from an API declares that API's command.

A person can run a `read` or `change` command themselves, with its secrets, using `jethro call NAME [ARGS]…`, such as when they reply to a report in a chat and want something done that a job would do. It runs from the jobs folder with `JETHRO_FOLDER` set but no job or run, since no job asked for it. A `contact` command refuses, because it runs only from an approved ask. An agent's shell can't use `jethro call`: its sandbox hides the data folder, and with it the list of jobs folders and the secrets.

### The two apps

Both apps run headless, with no permission prompts, no user or project settings, and no MCP servers but Jethro's.

| | Claude Code | Codex |
|---|---|---|
| Starts as | `claude -p --output-format stream-json --permission-mode dontAsk --setting-sources "" --settings JSON --strict-mcp-config --mcp-config JSON --tools Bash,Read,Edit,Write,Glob,Grep,WebSearch,WebFetch`, with the sandbox on and `failIfUnavailable` | `codex exec --ignore-user-config --ignore-rules --ephemeral --json -C RUN -`, with a `jethro` permission profile, `approval_policy="never"`, live web search and Jethro's MCP server, all in `-c` |
| Writes | the working folder | the working folder and temporary folders |
| Shell network | none | none |
| Reads | the jobs folder, skills, `path`, `read`, the app's own folders and the working folder; the home and data folders denied | the same, from a minimal system set up: its profile is a list of what it may read |
| Sandbox | Seatbelt on macOS, bubblewrap on Linux | Seatbelt on macOS, Landlock on Linux |
| Reviewer | `--json-schema`, web tools only, no session saved | `--output-schema`, web search, and a read-only shell that sees only the system and its own folders, because Codex can't turn its shell off |

The prompt goes to both on stdin. Each app's own install folders are readable, following links to the release they point to, but never the home folder itself.

### Checking the sandbox

Every job's rules should tell the agent to run `jethro sandbox-check` from its shell first and stop if it fails. The check tries to write to the data folder and to read a canary secret that `jethro install` stores. If either works, the agent isn't sandboxed: the check says so and exits 1, and the report names the run.

## Results

A run ends with one result: a status, a one-line summary of at most 500 characters, and the files or URLs it produced.

| Status | Means |
|---|---|
| `ok` | It did the job. |
| `no_change` | It checked and there was nothing to do. |
| `waiting` | A usage limit stopped it; the summary says when it resets. |
| `needs_you` | A person has to decide something before it can go on. |
| `failed` | It couldn't finish; the summary says why. |

`evidence` says what an `ok` must point to. With `file`, an `ok` names at least one output file. With `url`, the agent can't record `ok` at all. The command that published the work records it, with the URL, through `jethro record`, so success means something was really published. The report checks that each output of an `ok` or `no_change` still exists, as a non-empty file or a URL answering 200 with a real page, and reports the run as failed if it doesn't.

## Asks

An ask is something only a person can decide. Each gets a number that's never reused, so a reply about item 12 can't land on a newer item that took its place. Making the same ask twice for the same job doesn't add a second one.

An ask can carry an **action**: one of the job's `contact` commands with exact arguments. Jethro stores the SHA-256 of every file in the run's folder that the arguments name.

- `jethro asks` lists what's open, with each action's command and arguments.
- `jethro approve NUMBER` runs the action exactly as proposed, with its secrets, and records how it went. If a file it names has changed since the ask was made, it refuses and says which. If the change is yours, such as an edit to a draft, `--accept-changes` runs it as edited.
- `jethro deny NUMBER` closes it without running anything.
- `jethro close NUMBER` closes an ask without an action, once it's dealt with.

## Review

A job with `review` can ask for an independent review of a draft in its working folder, through the `review` tool or `jethro review`. The reviewer is a fresh agent on the reviewer app with web tools and nothing else: no files beyond what it's shown, no accounts, no MCP. It sees the job's brief, the draft, any context files the caller names, and what earlier reviews of the same draft found. Jethro tells it what each field means, whatever the brief says, and it answers in a fixed shape:

```json
{"approved": false, "research_complete": true,
 "findings": ["The second paragraph dates the release to 2025; the vendor's notes say 2026."],
 "edits": [{"find": "released in 2025", "replace": "released in 2026"}]}
```

- **Edits** are the reviewer's own fixes. Each `find` must occur exactly once in the draft (for JSON, once among its string values). Jethro applies them to the file, so the approval covers the fixed draft. An edit that doesn't apply becomes a finding.
- **`research_complete: false`** means the reviewer couldn't reach its sources. That says nothing about the draft, so it isn't counted as a round, and the caller is told to try again later.
- **Approved** means `approved`, `research_complete` and no findings.

Each round is stored with the SHA-256 of the exact draft. The same draft is never reviewed twice; asking again returns the stored decision. After `[review] rounds` reviews in one run without approval, the draft is going in circles: Jethro refuses further reviews and the agent records `needs_you`.

Before publishing, a command runs `jethro approved --run RUN --file FILE`, which exits 0 only if that exact content passed. What's published is byte for byte what the reviewer approved.

## Delivery

A live job's `deliver` command gets the run's result as JSON on stdin after every run that recorded `ok`, `needs_you` or `failed`. It's how a result reaches a person: posting a report to a chat, opening an issue, sending a notification. If it fails, the result becomes `failed` with "couldn't deliver", because a result nobody received didn't happen.

`external` jobs cover the other direction. When something else starts a job on its own schedule, such as a chat app's scheduler starting a conversation someone replies to, the job is `external` with the schedule it runs on. It calls `jethro start ID` and `jethro record` like a script would, and the report judges it like any other job.

## The report

`jethro status` builds the report from the database alone, without a model, so it works when every usage allowance is gone. It prints JSON by default and Markdown with `--format markdown`. `--save` stores it, and the next report covers everything since the last saved one.

For each live job's latest slot in that time, the job's state is one of:

| State | When |
|---|---|
| `ok`, `no_change`, `waiting`, `needs_you`, `failed` | the result for that slot, counting results from 10 minutes before the slot until 10 minutes before the next |
| `failed` | it recorded `ok` or `no_change`, but an output is missing |
| `scheduled` | due, queued or running, and not yet late |
| `late` | past `late_after` with no result: "started at TIME and never finished", "waited for APP and never started", or "didn't run; it was due TIME" |

The report also lists the open asks with their actions, every run that failed the sandbox check, a stopped tick (no heartbeat for 15 minutes), each `[[checks]]` command's result (it prints `{"ok": bool, "text": "..."}` lines), each job's token usage, and when each job runs next. A `quiet` job appears only when its state isn't `ok`, `no_change` or `scheduled`.

## Usage windows

Subscription plans meter use in windows that start with the first request. `jethro ping claude` (or `codex`) sends one tiny request with no tools, from an empty folder, to start a window at a time you choose, so it resets before you need it. As a `script` job scheduled before the night's runs, it lines the windows up with your day.

## Commands

| Command | Does |
|---|---|
| `init PATH` | Make a jobs folder with `jethro.toml`, `RULES.md` and a job template, and register it. |
| `add PATH`, `remove PATH`, `folders` | Register a jobs folder, unregister one, list them. |
| `new PATH` | Make a job from the template at PATH, inside a registered jobs folder. Its id is the last part of the path. It starts off. |
| `list` | Every job with its folder, state, app, schedule and next run. Checks every header. |
| `live ID`, `off ID` | Switch a job on or off. |
| `run ID` | Start one now, in the background. |
| `show ID` | How the latest run ended, its outputs, its usage and the end of its log. |
| `tick` | Start every live job that's due. The operating system runs this. |
| `record ID STATUS SUMMARY [--output X]…` | Record a result, from a script or a command. |
| `start ID` | Note an external job's start and make its run folder. |
| `ask ID TITLE [--detail TEXT]` | Add an ask from a script or command. |
| `asks`, `approve NUMBER`, `deny NUMBER`, `close NUMBER` | See and settle asks. |
| `call [--folder PATH] NAME [ARGS]…` | Run a declared `read` or `change` command yourself, with its secrets. |
| `review --run RUN --file FILE [--context FILE]…` | Review a draft. |
| `approved --run RUN --file FILE` | Exit 0 only if this exact content passed review. |
| `status [--save] [--format markdown]` | The report. |
| `ping APP` | Start a usage window. |
| `secret set NAME`, `secret list`, `secret delete NAME` | Manage the secrets commands use. |
| `install`, `uninstall` | Set up or remove the tick, and the sandbox canary. |
| `check` | Whether the apps a job uses are installed and signed in, the tick is installed and running, the sandbox works on this system (bubblewrap on Linux), the canary is in place, the data and jobs folders are outside temporary folders, and every skill and secret a job names exists. |
| `sandbox-check` | Run from an agent's shell: exits 1 if the shell isn't sandboxed. |
| `serve --run RUN` | Jethro's MCP server. Started by the app, never by hand. |
| `search QUERY`, `schema COMMAND` | Find a command and read its fields. |

Every command is defined once, with a summary written for an agent and keywords for search, and that definition gives it its flags, its `--help`, its `schema` and its `search` entry. Results go to stdout as JSON, and nothing else does. An error is one readable sentence on stderr, with exit code 1, or 2 for a usage error. A mistyped command lists the closest matches.

## The database

`jethro.db` in the data folder holds:

- registered jobs folders;
- each job's on/off switches and schedule changes, with when;
- claimed slots;
- runs: job, slot, app, model, the job file's SHA-256, the message the agent was given, start, end, exit code, token usage, log path, and result with its outputs;
- asks, their actions and file hashes, and how each was settled;
- review rounds;
- heartbeats, saved reports and failed sandbox checks.

Tables are `STRICT` with foreign keys on, and the schema enforces its rules with `CHECK`, `UNIQUE` and foreign keys. Triggers log every change to an `activity` table, with the row before and after. Schema changes are new numbered migrations, applied in order whenever a command opens the database; a shipped migration is never edited. The database runs in WAL mode, because the tick, every run's MCP server and a person at the terminal all use it at once.

Only Jethro writes the database. Commands and scripts change it through `jethro`.

## Not yet

- **Other triggers.** Starting a job when another records `ok`, on a webhook, or when a file changes. An `after:` header field would fit, when a job needs it.
- **A browsable history.** `jethro render` writing a static HTML page of runs and results, without a server.

## Not included

- **Windows.** Neither app's sandbox and neither scheduler carries over.
- **Retries.** A failed run waits for a person, because a retry loop is how an unattended agent burns a usage allowance overnight.
- **Hosting.** Runs happen on your computer, under your sign-ins.

## Open questions

- **Linux.** The Linux pieces (the systemd timer, bubblewrap and Landlock, the data folder's place) follow each tool's documentation and are covered by tests, but neither app has run a job under Jethro on Linux yet.
