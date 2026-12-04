//! `rapidlocate` command-line tool. Commands are thin wrappers around `rapidlocate-core`;
//! results go to stdout as JSON, messages for people to stderr.

mod config;
mod inspect;
mod job;
mod tag;
mod watch;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "rapidlocate", version, about = "Geotag photos from GPS tracks")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print information about this build as JSON.
    Info,
    Inspect(inspect::Args),
    Tag(tag::Args),
    Watch(watch::Args),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Info => print_json(&rapidlocate_core::core_info()),
        Command::Inspect(args) => inspect::run(&args),
        Command::Tag(args) => tag::run(&args),
        Command::Watch(args) => watch::run(&args),
    }
}

/// Prints `value` as pretty JSON; the exit code says whether that worked.
fn print_json(value: &impl serde::Serialize) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
