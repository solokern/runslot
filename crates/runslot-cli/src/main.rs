//! `runslot run -- cargo test`: one heavy command at a time, however many agents there are.

#![forbid(unsafe_code)]

mod args;
mod commands;
mod config;
mod exit;
mod init;
mod json;
mod layer;
mod output;
mod run;
mod sim;
mod text;
mod values;

use args::Command;
use exit::Failure;
use std::process::ExitCode;

const HELP: &str = include_str!("../assets/help.txt");
const SCHEMA: &str = include_str!("../assets/v1.output.schema.json");
const VERSION: &str = concat!("runslot ", env!("CARGO_PKG_VERSION"), "\n");

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let wants_json = args::wants_json(&args);
    let is_run = args::is_run(&args);
    let result = args::parse(args).and_then(|(command, common)| match command {
        Command::Status => commands::status(&common),
        Command::Run(run) => run::run(run, &common),
        Command::Wait(wait) => commands::wait(&wait, &common),
        Command::Lease(lease) => commands::lease(lease, &common),
        Command::Sim(sim) => sim::sim(sim, &common),
        Command::Gc(gc) => commands::gc(gc, &common),
        Command::Config => commands::config(&common),
        Command::Init(host) => {
            let (text, place) = init::snippet(host);
            output::warn(place);
            Ok(say(&text))
        }
        Command::AgentGuide => Ok(say(init::GUIDE)),
        Command::Schema => Ok(say(SCHEMA)),
        Command::Help => Ok(say(HELP)),
        Command::Version => Ok(say(VERSION)),
    });
    result.unwrap_or_else(|failure| report(&failure, wants_json, is_run))
}

fn say(text: &str) -> ExitCode {
    output::print(text);
    ExitCode::SUCCESS
}

fn report(failure: &Failure, as_json: bool, is_run: bool) -> ExitCode {
    output::warn(&failure.message);
    if as_json {
        let print = if is_run {
            output::print_to_stderr
        } else {
            output::print
        };
        print(&json::failure(failure));
    }
    ExitCode::from(failure.kind.code())
}
