//! The `zayla` command. One module per command (or group of commands), each
//! with a `run` that [`main`] dispatches to; [`open`] opens the Library to
//! read it or, as its one writer, to change it.

use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod open;
mod serve;

#[derive(Parser)]
#[command(name = "zayla", about = "A personal archive for your documents")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the Library at http://localhost:<port> (PORT, or 3000).
    Serve {
        /// The port to listen on; 0 for any free one.
        port: Option<String>,
    },
}

/// A command that couldn't do what it was asked, in words for its user.
pub struct Failure(pub String);

fn main() -> ExitCode {
    let cli = Cli::parse();
    let outcome = match cli.command {
        Command::Serve { port } => serve::run(port),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure(message)) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
