//! Persistent per-host session state for single-instance detection.

mod store;

#[cfg(test)]
mod tests;

pub use store::{
    is_pid_alive, read_live_state, remove_state, resolve_state_dir, sanitize_host, state_path,
    write_state, HostState,
};
