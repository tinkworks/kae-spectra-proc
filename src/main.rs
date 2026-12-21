//! The process table for macOS and Linux: pid, parent, process group, user, start time, CPU time, RSS and trees, from libproc and /proc.

use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(name = "kae-spectra-proc", version, about)]
struct Cli {}

fn main() -> ExitCode {
    let Cli {} = Cli::parse();
    ExitCode::SUCCESS
}
