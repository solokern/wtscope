//! `wtscope`: what is going on in all worktrees of a repository, without touching any of them.

#![forbid(unsafe_code)]

mod args;
mod commands;
mod config;
mod exit;
mod identity;
mod init;
mod json;
mod merge;
mod output;
mod text;

use args::Command;
use exit::Failure;
use std::process::ExitCode;

const HELP: &str = include_str!("../assets/help.txt");
const AGENT_GUIDE: &str = include_str!("../assets/agent-guide.md");
const SCHEMA: &str = include_str!("../assets/v1.output.schema.json");
const VERSION: &str = concat!("wtscope ", env!("CARGO_PKG_VERSION"), "\n");

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let wants_json = args::wants_json(&args);
    let result = args::parse(args).and_then(|command| match command {
        Command::Overview(options) => commands::overview(&options),
        Command::Overlaps {
            options,
            scope,
            gate,
        } => commands::overlaps(&options, &scope, gate),
        Command::Stale(options) => commands::stale(&options),
        Command::MergeCheck(options) => merge::check(&options),
        Command::Identity(options) => identity::check(&options),
        Command::Config(options) => commands::config(&options),
        Command::Init(options) => Ok(init::print(&options)),
        Command::Schema => Ok(say(SCHEMA)),
        Command::AgentGuide => Ok(say(AGENT_GUIDE)),
        Command::Help => Ok(say(HELP)),
        Command::Version => Ok(say(VERSION)),
    });
    result.unwrap_or_else(|failure| report(&failure, wants_json))
}

fn say(text: &str) -> ExitCode {
    output::print(text);
    ExitCode::SUCCESS
}

fn report(failure: &Failure, as_json: bool) -> ExitCode {
    output::warn(&failure.message);
    if as_json {
        output::print(&json::failure(failure));
    }
    ExitCode::from(failure.kind.code())
}
