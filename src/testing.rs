use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::{self, Layout, Outcome};
use crate::context::Context;
use crate::context::testing::context;

pub struct Bench {
    pub dir: tempfile::TempDir,
}

impl Bench {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    /// A bench with the repository's sample jobs folder copied in and registered.
    pub fn sample() -> Self {
        let bench = Self::new();
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("sample"),
            &bench.path("jobs"),
        );
        bench.ok(&["add", "jobs"]);
        bench
    }

    /// Adds a contact command, `email`, that prints what it would send, and lets weekly-brief use it.
    pub fn add_contact_command(&self) {
        let script = self.path("jobs/bin/email");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf 'sent %s' \"$(cat \"$JETHRO_RUN/$1\")\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml = self.path("jobs/jethro.toml");
        let mut text = std::fs::read_to_string(&toml).unwrap();
        text.push_str("\n[commands.email]\nrun = \"bin/email\"\nsummary = \"Email a note.\"\neffect = \"contact\"\n");
        std::fs::write(&toml, text).unwrap();
        let header = self.path("jobs/news/weekly-brief/AUTOMATION.md");
        let text = std::fs::read_to_string(&header).unwrap().replace(
            "commands: [feeds, publish]",
            "commands: [feeds, publish, email]",
        );
        std::fs::write(&header, text).unwrap();
    }

    pub fn context(&self) -> Context {
        let mut context = context(&self.path("data"));
        context.cwd = self.dir.path().to_path_buf();
        context
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    pub fn run(&self, args: &[&str]) -> Outcome {
        let mut full = vec!["jethro"];
        full.extend(args);
        let mut context = self.context();
        cli::run(full, Layout::Compact, move |data| {
            if let Some(data) = data {
                context.data = data;
            }
            Ok(context)
        })
    }

    pub fn ok(&self, args: &[&str]) -> Value {
        let outcome = self.run(args);
        assert_eq!(outcome.code, 0, "{args:?}: {}", outcome.stderr);
        serde_json::from_str(&outcome.stdout).unwrap()
    }

    pub fn fails(&self, args: &[&str]) -> String {
        let outcome = self.run(args);
        assert_ne!(outcome.code, 0, "{args:?} should fail: {}", outcome.stdout);
        outcome.stderr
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
