use std::collections::BTreeMap;

use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};

use crate::context::Context;
use crate::error::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Integer,
    Choice(&'static [&'static str]),
    Words,
    Rest,
    Repeated,
    Switch,
}

#[derive(Clone)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    pub required: bool,
    pub positional: bool,
    pub description: String,
}

impl Field {
    pub fn flag(name: &str, kind: Kind, description: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            kind,
            required: false,
            positional: false,
            description: description.into(),
        }
    }

    pub fn positional(name: &str, kind: Kind, description: impl Into<String>) -> Self {
        Self {
            positional: true,
            required: true,
            ..Self::flag(name, kind, description)
        }
    }

    pub fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }

    pub fn optional(self) -> Self {
        Self {
            required: false,
            ..self
        }
    }
}

pub enum Handler {
    Catalog(fn(&[Command], &Input) -> Result<Value>),
    Run(fn(&Context, &Input) -> Result<Value>),
}

pub struct Command {
    pub name: String,
    pub summary: String,
    pub keywords: Vec<&'static str>,
    pub fields: Vec<Field>,
    pub handler: Handler,
}

impl Command {
    pub fn new(name: impl Into<String>, summary: impl Into<String>, handler: Handler) -> Self {
        Self {
            name: name.into(),
            summary: summary.into(),
            keywords: Vec::new(),
            fields: Vec::new(),
            handler,
        }
    }

    pub fn run(
        name: impl Into<String>,
        summary: impl Into<String>,
        handler: fn(&Context, &Input) -> Result<Value>,
    ) -> Self {
        Self::new(name, summary, Handler::Run(handler))
    }

    pub fn keywords(mut self, keywords: &[&'static str]) -> Self {
        self.keywords.extend_from_slice(keywords);
        self
    }

    pub fn field(mut self, field: Field) -> Self {
        self.fields.push(field);
        self
    }

    pub fn clap(&self, word: &str) -> clap::Command {
        self.fields.iter().fold(
            clap::Command::new(word.to_string()).about(self.summary.clone()),
            |command, field| command.arg(arg(field)),
        )
    }

    pub fn schema(&self) -> Value {
        let fields: Vec<Value> = self.fields.iter().map(field_schema).collect();
        json!({ "command": self.name, "summary": self.summary, "fields": fields })
    }

    pub fn input(&self, matches: &ArgMatches) -> Input {
        let mut values = BTreeMap::new();
        for field in &self.fields {
            let given = match field.kind {
                Kind::Switch => Some(Given::Switch(matches.get_flag(&field.name))),
                Kind::Words => matches
                    .get_many::<String>(&field.name)
                    .map(|words| Given::Text(words.cloned().collect::<Vec<_>>().join(" "))),
                Kind::Rest | Kind::Repeated => matches
                    .get_many::<String>(&field.name)
                    .map(|items| Given::List(items.cloned().collect())),
                Kind::Integer => matches
                    .get_one::<i64>(&field.name)
                    .map(|n| Given::Integer(*n)),
                _ => matches
                    .get_one::<String>(&field.name)
                    .map(|text| Given::Text(text.clone())),
            };
            if let Some(given) = given {
                values.insert(field.name.clone(), given);
            }
        }
        Input(values)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Given {
    Text(String),
    Integer(i64),
    List(Vec<String>),
    Switch(bool),
}

#[derive(Default)]
pub struct Input(pub BTreeMap<String, Given>);

impl Input {
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.0.get(name) {
            Some(Given::Text(text)) => Some(text),
            _ => None,
        }
    }

    pub fn required(&self, name: &str) -> &str {
        self.text(name).unwrap_or_default()
    }

    pub fn integer(&self, name: &str) -> Option<i64> {
        match self.0.get(name) {
            Some(Given::Integer(number)) => Some(*number),
            _ => None,
        }
    }

    pub fn list(&self, name: &str) -> Vec<String> {
        match self.0.get(name) {
            Some(Given::List(items)) => items.clone(),
            _ => Vec::new(),
        }
    }

    pub fn switch(&self, name: &str) -> bool {
        matches!(self.0.get(name), Some(Given::Switch(true)))
    }
}

fn arg(field: &Field) -> Arg {
    let arg = Arg::new(field.name.clone())
        .help(field.description.clone())
        .required(field.required);
    let arg = if field.positional {
        arg.value_name(field.name.to_uppercase())
    } else {
        arg.long(field.name.clone())
            .value_name(value_name(field.kind))
    };
    match field.kind {
        Kind::Switch => arg.action(ArgAction::SetTrue),
        Kind::Words => arg.num_args(1..),
        Kind::Rest => arg
            .num_args(0..)
            .trailing_var_arg(true)
            .allow_hyphen_values(true),
        Kind::Repeated => arg.action(ArgAction::Append),
        Kind::Integer => arg.value_parser(clap::value_parser!(i64)),
        Kind::Choice(choices) => arg.value_parser(PossibleValuesParser::new(choices)),
        Kind::Text => arg,
    }
}

fn value_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "N",
        Kind::Choice(_) => "CHOICE",
        _ => "TEXT",
    }
}

fn field_schema(field: &Field) -> Value {
    let mut schema = json!({
        "name": field.name,
        "type": type_name(field.kind),
        "required": field.required,
        "description": field.description,
    });
    if field.positional {
        schema["positional"] = Value::Bool(true);
    } else {
        schema["flag"] = Value::String(format!("--{}", field.name));
    }
    if let Kind::Choice(choices) = field.kind {
        schema["choices"] = json!(choices);
    }
    schema
}

fn type_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text | Kind::Words => "string",
        Kind::Integer => "integer",
        Kind::Choice(_) => "choice",
        Kind::Rest | Kind::Repeated => "list of strings",
        Kind::Switch => "boolean",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Command {
        Command::run("things add", "Add a thing.", |_, _| Ok(Value::Null))
            .field(Field::positional("id", Kind::Text, "Its id."))
            .field(Field::flag(
                "size",
                Kind::Choice(&["small", "big"]),
                "How big.",
            ))
            .field(Field::flag("output", Kind::Repeated, "A file it made."))
            .field(Field::flag("number", Kind::Integer, "A number."))
            .field(Field::flag("wait", Kind::Switch, "Wait."))
    }

    #[test]
    fn one_definition_gives_flags_schema_and_input() {
        let command = sample();
        let matches = command
            .clap("add")
            .try_get_matches_from([
                "add", "lamp", "--size", "big", "--output", "a", "--output", "b", "--number", "3",
                "--wait",
            ])
            .unwrap();
        let input = command.input(&matches);
        assert_eq!(input.text("id"), Some("lamp"));
        assert_eq!(input.text("size"), Some("big"));
        assert_eq!(input.list("output"), ["a", "b"]);
        assert_eq!(input.integer("number"), Some(3));
        assert!(input.switch("wait"));

        let schema = command.schema();
        assert_eq!(schema["fields"][0]["positional"], true);
        assert_eq!(schema["fields"][1]["choices"], json!(["small", "big"]));
        assert_eq!(schema["fields"][2]["type"], "list of strings");
    }

    #[test]
    fn rejects_bad_values_while_parsing() {
        for args in [
            vec!["add"],
            vec!["add", "lamp", "--size", "huge"],
            vec!["add", "lamp", "--number", "three"],
        ] {
            assert!(sample().clap("add").try_get_matches_from(args).is_err());
        }
    }
}
