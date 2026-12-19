//! Loopback networking helpers: ephemeral ports, host rewriting, and HTTP/1.1 requests.

mod http;
mod ports;

#[cfg(test)]
mod tests;

pub use http::{http_request, percent_encode_query, HttpResponse};
pub use ports::{get_free_port, is_port_in_use, rewrite_upstream_host, wait_for_port};
