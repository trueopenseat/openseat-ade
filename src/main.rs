//! OpenSeat ADE: a coding agent and its panel in the browser.

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("openseat-ade {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    eprintln!("openseat-ade: nothing to run yet, the first version is being built.");
    ExitCode::FAILURE
}
