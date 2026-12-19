//! Binary entrypoint for `abp` (`agent-browser-proxy`).
//!
//! Parses CLI arguments with `clap` and dispatches through [`RealRuntime`].

use std::process::ExitCode;

use clap::Parser;

use agent_browser_proxy::cli::{run_with_runtime, CliArgs, RealRuntime};

#[tokio::main]
async fn main() -> ExitCode {
    let args = CliArgs::parse();
    let rt = RealRuntime::default();
    match run_with_runtime(&args, &rt).await {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("abp: {err}");
            ExitCode::FAILURE
        }
    }
}
