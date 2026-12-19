//! CLI argument parsing and top-level command dispatch.

mod args;
mod run;

#[cfg(test)]
mod tests;

pub use args::{BrowserMode, CliArgs};
pub use run::{create_tb_tab, run_with_runtime, RealRuntime, Runtime};
