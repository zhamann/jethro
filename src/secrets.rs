use std::io::Read;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::{files, folder, job};

pub const CANARY: &str = ".canary";

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "secret set",
            "Store a secret a command needs, typed at a hidden prompt or piped on stdin. Only declared commands receive it.",
            set,
        )
        .keywords(&["store", "save", "key", "token", "password", "api", "credential"])
        .field(Field::positional("name", Kind::Text, "The secret's name, as a command's `secrets` names it.")),
        Command::run("secret list", "List the stored secrets by name. Values are never shown.", list)
            .keywords(&["keys", "tokens", "credentials", "names"]),
        Command::run("secret delete", "Delete a stored secret.", delete)
            .keywords(&["remove", "forget", "key", "token"])
            .field(Field::positional("name", Kind::Text, "The secret's name.")),
    ]
}

fn path(context: &Context, name: &str) -> Result<PathBuf> {
    if !folder::is_name(name) {
        return Err(Error::usage(
            "A secret's name is lowercase words joined by hyphens, like site-token.",
        ));
    }
    Ok(context.secrets().join(name))
}

pub fn read(context: &Context, name: &str) -> Result<String> {
    let path = path(context, name)?;
    std::fs::read_to_string(&path).map_err(|_| {
        Error::failed(format!(
            "There's no secret named {name}. Store it with `jethro secret set {name}`."
        ))
    })
}

fn set(context: &Context, input: &Input) -> Result<Value> {
    let name = input.required("name");
    let path = path(context, name)?;
    let value = (context.read_secret)()?;
    if value.is_empty() {
        return Err(Error::usage("The secret is empty, so nothing was stored."));
    }
    files::write_private(&path, value.as_bytes())?;
    Ok(json!({ "stored": name }))
}

fn list(context: &Context, _: &Input) -> Result<Value> {
    let mut names: Vec<String> = match std::fs::read_dir(context.secrets()) {
        Ok(entries) => entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    Ok(json!(names))
}

fn delete(context: &Context, input: &Input) -> Result<Value> {
    let name = input.required("name");
    std::fs::remove_file(path(context, name)?)
        .map_err(|_| Error::failed(format!("There's no secret named {name}.")))?;
    Ok(json!({ "deleted": name }))
}

pub fn ensure_canary(context: &Context) -> Result<()> {
    let path = context.secrets().join(CANARY);
    if path.exists() {
        return Ok(());
    }
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    files::write_private(&path, job::hex(&bytes).as_bytes())
}

#[cfg(test)]
mod tests {
    use crate::testing::Bench;

    #[test]
    fn stores_lists_and_deletes_without_showing_values() {
        let bench = Bench::new();
        assert_eq!(
            bench.ok(&["secret", "set", "site-token"])["stored"],
            "site-token"
        );
        let listed = bench.ok(&["secret", "list"]);
        assert_eq!(listed, serde_json::json!(["site-token"]));
        assert!(!listed.to_string().contains("typed-secret"));
        let stored = bench.path("data/secrets/site-token");
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), "typed-secret");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&stored).unwrap().permissions().mode() & 0o777,
            0o600
        );
        bench.ok(&["secret", "delete", "site-token"]);
        assert_eq!(bench.ok(&["secret", "list"]), serde_json::json!([]));
        assert!(
            bench
                .fails(&["secret", "set", "Bad Name"])
                .contains("lowercase")
        );
    }
}
