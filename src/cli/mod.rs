//! CLI argument parsing and top-level command dispatch.

mod args;
mod desktop;
mod run;
mod tb;

#[cfg(test)]
mod tests;

pub use args::{BrowserMode, CliArgs};
pub use run::{run_with_runtime, RealRuntime, Runtime};
pub use tb::create_tb_tab;
