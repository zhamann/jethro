# Jethro

Jethro is a command-line tool, `jethro`, that runs scheduled AI agent jobs on your own computer, with Claude Code or Codex, on macOS or Linux. Each job is an `AUTOMATION.md` in a jobs folder the user keeps in Git. Jethro starts each job on time in the app's sandbox, runs a short list of declared commands for the agent, has a second agent review its work before anything is published, holds anything that contacts someone for approval, and reports what happened. [docs/spec.md](docs/spec.md) is the design. Read it before changing behavior, and change it in the same pull request.

## Private data

The repository will be public. A real user's jobs, database, runs, logs, settings and secrets never enter it, whether as a file, fixture, test, log, PR text or commit message.

- Examples and tests use only the made-up jobs folder in `sample/`.
- Write paths with `~` or a made-up user, never a real home folder.
- Run the binary only with `--data` pointing into a temporary directory, never at the platform data folder.
- `tools/check-private` fails the pre-commit hook and CI's first step if a tracked file is a database or a run folder, or names a real home folder.

## Stack

- Rust (2024 edition), one crate at the repo root.
- Hooks live in `.githooks`; turn them on with `git config core.hooksPath .githooks`.

## Commands

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. After a change, run all three and read their whole output, not a `grep` or `tail` of it. CI runs `tools/check-private`, then the same three on macOS and Linux from the pull request that adds the crate.
- Don't silence a lint. If one is wrong for Jethro, say so in the pull request.

## Code

- No comments, apart from a single-line `// WARNING:` for a hazard someone will step on again. Make the code explain itself with names, types and small functions. Reasons go in the pull request.
- Parse anything from outside (flags, headers, TOML, the database, an app's output) into checked values instead of trusting its shape.
- Read settings (`--data`, `JETHRO_DATA`, the environment, the clock) only in `main`. Everything below takes the data folder and the current time as arguments.
- Everything that knows how to start Claude Code or Codex lives in one module per app, behind one interface. Nothing else names an app's flags.

## Tests

- Use the real implementation: a real data folder in a temporary directory and a copy of `sample/`, driven through the binary's own commands. Never read or write environment variables in a test.
- Never start a real Claude Code or Codex, or touch a real secret store, in a test. Tests put a fake app on the run's `PATH` that records how it was started and acts out a run (recording a result, calling a tool, hitting a usage limit, hanging), and keep secrets in the test's temporary data folder.
- Put unit tests beside their subject (`#[cfg(test)]` in the module). `tests/` holds the tests that run the built binary.

## Command design

- Each command is defined once, with a summary written for an AI agent and keywords for search. That one definition gives it its flags, its `schema` output, its `search` entry and its `--help`.
- Results go to stdout as JSON, and nothing else does. Errors go to stderr as one readable sentence, with exit code 1 (2 for a usage error). A mistyped command lists the closest matches.
- Jethro writes a jobs folder only in `init` and `new`. Everything it changes on its own is in the database.

## Database

- Tables are `STRICT` with foreign keys on, and the schema enforces the rules with `CHECK`, `UNIQUE` and foreign keys. Turn violations into sentences a person can read.
- Triggers on every table log each change to `activity`.
- Schema changes are new numbered files in `migrations/`, applied in order whenever a command opens the database. Never edit a shipped migration.

## Git and pull requests

- All changes land through pull requests; never push to `main`.
- Branch names: `<type>/<short-description>`, e.g. `feat/schedules`.
- PR titles and commit messages follow Conventional Commits (`feat:`, `fix:`, `chore:`, `build:`, `docs:`, `test:`, `refactor:`).
