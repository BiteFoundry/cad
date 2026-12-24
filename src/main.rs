use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cad", version, about = "Pure-Rust 2D CAD engine")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run Phase 0 parser, geometry, encoding, and 100k-entity spatial benchmark gates.
    Spike {
        #[arg(long, default_value = "fixtures")]
        fixtures: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Spike { fixtures } => cad::spike::run_spike(&fixtures),
    }
}
