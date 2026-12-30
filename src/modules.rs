//! The functions of the program, each in files of its own.

mod browse;
mod consoles;
#[cfg(test)]
pub mod example;
mod give;
mod look;
mod past;
mod show;

use crate::module::Module;

pub use browse::Settings as BrowserSettings;
pub use consoles::Settings as ConsoleSettings;

/// In the order of the help text and of the commands in the page.
pub static MODULES: &[&Module] = &[
    &show::MODULE,
    &look::MODULE,
    &consoles::MODULE,
    &give::MODULE,
    &past::MODULE,
    &browse::MODULE,
];
