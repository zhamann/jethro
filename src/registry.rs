use crate::command::Command;
use crate::{
    asks, folders, jobs, mcp, report, review, running, schema, search, secrets, system, tools,
};

pub fn commands() -> Vec<Command> {
    let mut all = vec![search::command(), schema::command()];
    all.extend(folders::commands());
    all.extend(jobs::commands());
    all.extend(running::commands());
    all.extend(asks::commands());
    all.extend(review::commands());
    all.extend(secrets::commands());
    all.push(tools::command());
    all.push(report::command());
    all.extend(system::commands());
    all.push(mcp::command());
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_are_unique_and_at_most_two_words() {
        let commands = commands();
        let names: HashSet<&str> = commands
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert_eq!(names.len(), commands.len());
        assert!(
            commands
                .iter()
                .all(|command| command.name.split(' ').count() <= 2)
        );
    }

    #[test]
    fn every_command_builds_valid_flags() {
        crate::cli::tree(&commands()).debug_assert();
    }
}
