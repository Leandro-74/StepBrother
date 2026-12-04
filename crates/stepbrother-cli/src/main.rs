use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "stepbrother",
    version,
    about = "Discover, inspect and operate network scanners"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print local environment and build diagnostics.
    Doctor,
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Doctor) => {
            println!("stepbrother {}", env!("CARGO_PKG_VERSION"));
            println!("stage: M0 (workspace skeleton)");
        }
        None => {
            println!("stepbrother {} - use --help", env!("CARGO_PKG_VERSION"));
        }
    }
}
