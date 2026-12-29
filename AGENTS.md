# Jethro

Jethro is a command-line tool, `jethro`, that runs scripts on a schedule on macOS or Linux and gives them a sandboxed Claude Code or Codex to call. [docs/spec.md](docs/spec.md) is the design. Read it before changing behavior, and change it in the same pull request.

Jethro does only what a script can't do for itself or can't be trusted to get right. Before adding a feature, show why a job's script can't do it.

## Private data

The repository is public. A real user's jobs, database, runs, logs, settings and secrets never enter it, whether as a file, fixture, test, log, PR text or commit message.

- Examples and tests use only the made-up jobs folder in `sample/`.
- Write paths with `~` or a made-up user, never a real home folder.
- Run the binary only with `--data` pointing into a throwaway folder, never at the platform data folder. `install` and `uninstall` change the computer's real schedule whatever `--data` says, so run them only with a fake `launchctl` or `crontab` first on `PATH`.

## Commands

- `bin/verify` runs every check, stopping at the first failure: `cargo fmt --check`, clippy, the tests, a build check on the oldest supported Rust, `cargo deny check` (advisories, licenses, banned crates and sources) and shellcheck. Run it after a change and read its whole output, not a `grep` or `tail` of it. It says how to install a tool it's missing. The pre-push hook and CI run it too, CI on Linux for a pull request and on macOS as well for `main`.
- `rust-toolchain.toml` pins the compiler for development, CI and releases. `rust-version` in `Cargo.toml` is the oldest Rust that `cargo install jethro` works on. Raise it only when a dependency needs a newer one.
- Don't silence a lint. If one is wrong for Jethro, say so in the pull request.
- `git config core.hooksPath .githooks`, once per clone, turns on the Git hooks.

## Code

- Rust (2024 edition), one crate at the repo root.
- No comments, apart from a single-line `// WARNING:` for a hazard someone will step on again. Make the code explain itself with names, types and small functions. Reasons go in the pull request.
- Parse anything from outside (flags, TOML, the database, an app's output) into checked values instead of trusting its shape.
- Read settings (`--data`, the environment, the clock) only in `main`. Everything below takes them from `Context`.
- Everything that knows how to start Claude Code or Codex lives in one module per app, behind one interface. Nothing else names an app's flags.
- After changing how an app is started, check its sandbox with the real app by hand: what it can read, write and reach, with each tool it has and not only the shell.
- Commands print for people. An error is one readable sentence on stderr, with exit code 1, 2 for a usage error, or 3 when an agent hits its app's usage limit.

## Tests

- Use the real implementation: a real data folder in a temporary directory and a copy of `sample/`, driven through the binary's own commands. Never read or write the test process's own environment variables.
- Never start a real Claude Code or Codex, or touch the real schedule, in a test. Tests put a fake `claude`, `codex`, `launchctl` and `crontab` on the run's `PATH`.
- Put unit tests beside their subject (`#[cfg(test)]` in the module). `tests/` holds the tests that run the built binary.

## Database

- Tables are `STRICT` with foreign keys on, and the schema enforces the rules with `CHECK`, `UNIQUE` and foreign keys.
- Schema changes are new numbered files in `migrations/`, listed in `src/store.rs` and applied in order whenever a command opens the database. Never edit a shipped migration. A job that's running keeps using the database while a newer Jethro migrates it, so a migration only adds what the version before it can ignore.

## Git and pull requests

- All changes land through pull requests; never push to `main`.
- Branch names: `<type>/<short-description>`, e.g. `feat/schedules`.
- PR titles and commit messages follow Conventional Commits (`feat:`, `fix:`, `chore:`, `build:`, `docs:`, `test:`, `refactor:`).
- To release, land a `chore: release X.Y.Z` pull request that raises the version in `Cargo.toml` and `Cargo.lock`. Once it's on `main`, the release workflow runs CI, publishes to crates.io and makes the GitHub release with the archives from `bin/build` and `bin/package`. If it fails, re-run the failed jobs: they skip what's already published. When GitHub has no Mac free, `.github/workflows/retry.yml` does that itself, up to three times, for CI on `main` and releases.
