//! Command-line argument definitions parsed via `clap`.
//!
//! Defines [`CliArgs`] and [`BrowserMode`] for `abp <ssh-host|local> [url]`.

use clap::{Parser, ValueEnum};

/// Browser backend managed by `abp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BrowserMode {
    /// `terminal-browser` running inside the terminal pane.
    Tb,
    /// Desktop Google Chrome or Chromium.
    Chrome,
}

/// Share a live local browser with remote & local AI coding agents over CDP.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(name = "abp", version, about)]
pub struct CliArgs {
    /// Remote SSH host / alias, or `local` for agents on this machine.
    pub target: String,

    /// Optional URL to open immediately.
    pub url: Option<String>,

    /// Browser backend to launch (`tb` or `chrome`).
    #[arg(short = 'b', long = "browser", value_enum, default_value_t = BrowserMode::Tb)]
    pub browser: BrowserMode,

    /// CDP port exposed on the target host (or locally for `local`).
    #[arg(short = 'p', long = "port", default_value_t = 9222, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: u16,
}
