use serde_json::{Value, json};

use crate::command::{Command, Field, Handler, Input, Kind};
use crate::error::{Error, Result};

const RESULTS: usize = 5;

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "the", "to", "of", "for", "in", "on", "at", "by", "with", "my", "our", "is",
    "it", "i", "we", "me", "from", "into", "this", "that", "what", "how", "do", "does",
];

pub fn command() -> Command {
    Command::new(
        "search",
        "Find the commands for a task described in plain words, best match first.",
        Handler::Catalog(run),
    )
    .keywords(&["find", "command", "help", "how", "which"])
    .field(Field::positional(
        "task",
        Kind::Words,
        "What you want to do, like \"switch a job on\".",
    ))
}

fn run(commands: &[Command], input: &Input) -> Result<Value> {
    let task = input.text("task").unwrap_or_default();
    if words(task).is_empty() {
        return Err(Error::usage("Describe the task to search for."));
    }
    let found: Vec<Value> = rank(commands, task)
        .into_iter()
        .map(|command| json!({ "command": command.name, "summary": command.summary }))
        .collect();
    Ok(Value::Array(found))
}

pub fn rank<'a>(commands: &'a [Command], task: &str) -> Vec<&'a Command> {
    let tokens = words(task);
    let documents: Vec<Vec<(String, usize)>> = commands.iter().map(terms).collect();
    let rarity: Vec<f64> = tokens
        .iter()
        .map(|token| rarity(&documents, token))
        .collect();
    let mut scored: Vec<(f64, usize, &Command)> = documents
        .iter()
        .zip(commands)
        .enumerate()
        .map(|(order, (document, command))| (score(document, &tokens, &rarity), order, command))
        .filter(|(score, _, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(RESULTS)
        .map(|(_, _, command)| command)
        .collect()
}

fn terms(command: &Command) -> Vec<(String, usize)> {
    [
        (command.name.as_str(), 6),
        (command.keywords.join(" ").as_str(), 3),
        (command.summary.as_str(), 2),
    ]
    .into_iter()
    .flat_map(|(text, weight)| words(text).into_iter().map(move |word| (word, weight)))
    .chain(
        command
            .fields
            .iter()
            .flat_map(|field| words(&field.name))
            .map(|word| (word, 1)),
    )
    .collect()
}

fn rarity(documents: &[Vec<(String, usize)>], token: &str) -> f64 {
    let total = documents.len() as f64;
    let containing = documents
        .iter()
        .filter(|document| document.iter().any(|(term, _)| term == token))
        .count() as f64;
    (1.0 + (total - containing + 0.5) / (containing + 0.5)).ln()
}

fn score(document: &[(String, usize)], tokens: &[String], rarity: &[f64]) -> f64 {
    tokens
        .iter()
        .zip(rarity)
        .map(|(token, rarity)| {
            let weight = document
                .iter()
                .filter(|(term, _)| term == token)
                .map(|(_, weight)| *weight)
                .max()
                .unwrap_or(0);
            weight as f64 * rarity
        })
        .sum()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| !word.is_empty() && !STOPWORDS.contains(&word.as_str()))
        .map(|word| stem(&word))
        .collect()
}

fn stem(word: &str) -> String {
    if let Some(root) = word.strip_suffix("ies").filter(|root| root.len() >= 3) {
        return format!("{root}y");
    }
    if let Some(root) = word
        .strip_suffix("es")
        .filter(|root| ["x", "ch", "sh"].iter().any(|end| root.ends_with(end)))
    {
        return root.to_string();
    }
    match word.strip_suffix('s') {
        Some(root) if root.len() >= 3 && !root.ends_with('s') => root.to_string(),
        _ => word.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn best(task: &str) -> String {
        let commands = registry::commands();
        rank(&commands, task)
            .first()
            .map(|command| command.name.clone())
            .unwrap_or_default()
    }

    #[test]
    fn finds_the_command_for_a_task() {
        let cases = [
            ("switch a job on", "live"),
            ("turn a job off", "off"),
            ("start a job now", "run"),
            ("what is waiting for me", "asks"),
            ("approve an action", "approve"),
            ("store an api key", "secret set"),
            ("register a jobs folder", "add"),
            ("make a new job", "new"),
            ("record the result of a run", "record"),
            ("morning report", "status"),
            ("install the scheduler", "install"),
            ("what fields does a command take", "schema"),
        ];
        for (task, command) in cases {
            assert_eq!(best(task), command, "{task}");
        }
    }

    #[test]
    fn returns_at_most_five_and_nothing_for_nonsense() {
        let commands = registry::commands();
        assert!(rank(&commands, "job").len() <= RESULTS);
        assert!(rank(&commands, "zebra quasar").is_empty());
    }

    #[test]
    fn stems_plurals() {
        assert_eq!(stem("entries"), "entry");
        assert_eq!(stem("jobs"), "job");
        assert_eq!(stem("address"), "address");
        assert_eq!(stem("boxes"), "box");
    }
}
