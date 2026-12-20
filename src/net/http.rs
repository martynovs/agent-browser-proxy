//! Minimal plaintext HTTP/1.1 client for `127.0.0.1` CDP discovery endpoints.
//!
//! Avoids pulling TLS/OpenSSL crates because `abp` only talks HTTP to local
//! loopback CDP ports (`127.0.0.1`).

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::{AbpError, Result};

/// Decoded HTTP/1.1 response from a local loopback endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status code (e.g. `200`, `404`).
    pub status: u16,
    /// Value of the `Content-Type` header, defaulting to `application/json`.
    pub content_type: String,
    /// UTF-8 response body.
    pub body: String,
}

/// Percent-encode a URL for placement in a `/json/new?<url>` query string.
pub fn percent_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(
                HEX.get(usize::from(byte >> 4)).copied().unwrap_or(b'0'),
            ));
            out.push(char::from(
                HEX.get(usize::from(byte & 0x0f)).copied().unwrap_or(b'0'),
            ));
        }
    }
    out
}

/// Send an HTTP/1.1 request to `127.0.0.1:<port><path>` with `Connection: close`.
pub async fn http_request(port: u16, method: &str, path: &str) -> Result<HttpResponse> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    let buf = read_http_response(&mut stream).await?;
    parse_http_response(&buf)
}

async fn read_http_response(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(buf);
        }
        buf.extend_from_slice(tmp.get(..n).unwrap_or_default());
    };
    if let Some(content_len) = parse_content_length(buf.get(..header_end).unwrap_or_default()) {
        let target = header_end + content_len;
        if buf.len() < target {
            let mut rest = vec![0u8; target - buf.len()];
            stream.read_exact(&mut rest).await?;
            buf.extend_from_slice(&rest);
        }
        buf.truncate(target);
    } else {
        stream.read_to_end(&mut buf).await?;
    }
    Ok(buf)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn parse_content_length(head: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(head);
    for line in text.lines().skip(1) {
        if let Some((name, val)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                return val.trim().parse::<usize>().ok();
            }
        }
    }
    None
}

/// Parse a raw HTTP/1.1 response buffer into [`HttpResponse`].
pub fn parse_http_response(raw: &[u8]) -> Result<HttpResponse> {
    let text = String::from_utf8_lossy(raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Err(AbpError::Http(
            "malformed HTTP response (missing header separator)".to_string(),
        ));
    };
    let mut lines = head.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| AbpError::Http("empty HTTP status line".to_string()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| AbpError::Http(format!("invalid HTTP status line: {status_line}")))?;

    let mut content_type = "application/json".to_string();
    let mut is_chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-type") {
                content_type = value.trim().to_string();
            } else if name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let decoded_body = if is_chunked {
        decode_chunked_body(body)?
    } else {
        body.to_string()
    };

    Ok(HttpResponse {
        status,
        content_type,
        body: decoded_body,
    })
}

/// Decode an HTTP/1.1 `Transfer-Encoding: chunked` body.
pub fn decode_chunked_body(mut rest: &str) -> Result<String> {
    let mut out = String::new();
    loop {
        let Some((size_line, after_size)) = rest.split_once("\r\n") else {
            return Err(AbpError::Http("truncated chunked body".to_string()));
        };
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|err| AbpError::Http(format!("invalid chunk size `{size_hex}`: {err}")))?;
        if size == 0 {
            return Ok(out);
        }
        let Some(chunk) = after_size.get(..size) else {
            return Err(AbpError::Http("chunk exceeds remaining body".to_string()));
        };
        out.push_str(chunk);
        let after_chunk = after_size.get(size..).unwrap_or("");
        rest = after_chunk.strip_prefix("\r\n").unwrap_or(after_chunk);
    }
}
