//! `agent-browser-proxy` (`abp`) library: shares a live local browser with remote
//! and local AI coding agents over CDP / `WebDriver` `BiDi`.

pub mod browser;
pub mod cli;
pub mod error;
pub mod net;
pub mod proxy;
pub mod state;
