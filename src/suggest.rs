use crate::command::Command;

const SHOWN: usize = 3;

pub fn unknown(commands: &[Command], typed: &str) -> String {
    let closest = closest(commands, typed);
    let hint = "Find one with jethro search \"<task>\".";
    if closest.is_empty() {
        format!("\"{typed}\" isn't a jethro command. {hint}")
    } else {
        format!(
            "\"{typed}\" isn't a jethro command. Closest: {}. {hint}",
            closest.join(", ")
        )
    }
}

pub fn closest<'a>(commands: &'a [Command], typed: &str) -> Vec<&'a str> {
    let typed: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if typed.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, usize, &str)> = commands
        .iter()
        .enumerate()
        .filter_map(|(order, command)| {
            let words: Vec<&str> = command.name.split(' ').collect();
            let count = words.len().min(typed.len());
            let theirs = words[..count].join(" ");
            let ours = typed[..count].join(" ");
            let distance = strsim::osa_distance(&ours, &theirs);
            let allowed = (theirs.len() / 3).max(2);
            (distance <= allowed).then_some((distance, order, command.name.as_str()))
        })
        .collect();
    scored.sort();
    scored
        .into_iter()
        .take(SHOWN)
        .map(|(_, _, name)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    #[test]
    fn lists_the_closest_commands() {
        let commands = registry::commands();
        let cases: [(&str, &[&str]); 4] = [
            ("lsit", &["list"]),
            ("asks clos", &["asks"]),
            ("tik", &["tick"]),
            ("secret st", &["secret set"]),
        ];
        for (typed, expected) in cases {
            let found = closest(&commands, typed);
            assert_eq!(&found[..expected.len()], expected, "{typed}");
        }
        assert!(closest(&commands, "zzzzzzzz").is_empty());
    }
}
