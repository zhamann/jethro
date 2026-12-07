use std::path::PathBuf;

use serde_json::Value;

use crate::cli::{self, Layout, Outcome};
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

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    pub fn run(&self, args: &[&str]) -> Outcome {
        let mut full = vec!["jethro"];
        full.extend(args);
        let root = self.dir.path().to_path_buf();
        cli::run(full, Layout::Compact, move |data| {
            let mut context = context(&root.join("data"));
            context.cwd = root.clone();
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
