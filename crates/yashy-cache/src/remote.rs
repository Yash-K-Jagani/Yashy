//! A read-through remote cache over plain HTTP.
//!
//! The cache is optional and best-effort by design: no network appears in
//! the default build path, and every failure here — unreachable server,
//! timeout, malformed answer, checksum mismatch — is a miss, which the
//! caller answers with an ordinary local build. Nothing in this module
//! can fail a build.
//!
//! Integrity is against corruption, not authenticity: an entry is
//! accepted only when the bytes hash (the store's FNV-1a checksum,
//! carried in its meta file) to what the server claims, and the key the
//! bytes were fetched under is the content key the local build computed
//! — so a wrong or damaged entry decodes as a miss, never as a wrong
//! program. A hostile server could still craft bytes that hash
//! consistently; point `--cache-remote` only at servers you trust, and
//! never at one in CI.
//!
//! The wire shape is deliberately the store's own layout over HTTP:
//! `GET /<key>/ir.ll` and `GET /<key>/meta.json` read an entry,
//! `PUT /<key>/ir.ll` writes one (the server recomputes the meta file,
//! exactly as a local `Store::put` does).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::{fnv1a, CacheKey};

/// A remote cache at `base` (`http://host:port[/prefix]`).
pub struct Remote {
    authority: String,
    prefix: String,
}

impl Remote {
    /// Parse `http://host:port[/prefix]`. Anything else — an `https://`
    /// URL, a bare host, an empty authority — is not a remote this
    /// client will speak to, and answers `None` (no remote, not an error).
    pub fn new(base: &str) -> Option<Remote> {
        let authority_and_prefix = base.strip_prefix("http://")?;
        let (authority, prefix) = match authority_and_prefix.find('/') {
            Some(at) => (
                &authority_and_prefix[..at],
                authority_and_prefix[at..].trim_end_matches('/'),
            ),
            None => (authority_and_prefix, ""),
        };
        if authority.is_empty() {
            return None;
        }
        Some(Remote {
            authority: authority.to_string(),
            prefix: prefix.to_string(),
        })
    }

    /// Fetch the entry for `key`, verified against its stored checksum.
    /// `None` on any miss or mismatch: the caller builds locally.
    pub fn fetch(&self, key: &CacheKey) -> Option<Vec<u8>> {
        let ir = self.request("GET", &format!("/{}/ir.ll", key.hex()), None)?;
        let meta = self.request("GET", &format!("/{}/meta.json", key.hex()), None)?;
        if fnv1a(&ir) != parse_meta_hash(&meta)? {
            return None;
        }
        Some(ir)
    }

    /// Store `bytes` under `key`. Best-effort: `false` on any failure,
    /// and the caller proceeds exactly as if no remote existed.
    pub fn store(&self, key: &CacheKey, bytes: &[u8]) -> bool {
        self.request("PUT", &format!("/{}/ir.ll", key.hex()), Some(bytes))
            .is_some()
    }

    fn request(&self, method: &str, path: &str, body: Option<&[u8]>) -> Option<Vec<u8>> {
        let addr = self
            .authority
            .to_socket_addrs()
            .ok()?
            .next()?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let body = body.unwrap_or(&[]);
        let request = format!(
            "{method} {}{path} HTTP/1.0\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.prefix,
            self.authority,
            body.len()
        );
        stream.write_all(request.as_bytes()).ok()?;
        if !body.is_empty() {
            stream.write_all(body).ok()?;
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).ok()?;
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = std::str::from_utf8(&raw[..split]).ok()?;
        let status: u32 = head
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        if !(200..300).contains(&status) {
            return None;
        }
        Some(raw[split + 4..].to_vec())
    }
}

/// The `hash` a store meta file carries, when it parses as one.
fn parse_meta_hash(meta: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(meta).ok()?;
    let at = text.find("\"hash\":")? + "\"hash\":".len();
    let rest = &text[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_http_urls_with_an_authority_parse() {
        assert!(Remote::new("http://127.0.0.1:7878").is_some());
        assert!(Remote::new("http://cache.local:7878/team").is_some());
        assert!(Remote::new("https://cache.local").is_none());
        assert!(Remote::new("cache.local:7878").is_none());
        assert!(Remote::new("http://").is_none());
        assert!(Remote::new("").is_none());
    }

    #[test]
    fn a_meta_hash_parses_and_garbage_does_not() {
        assert_eq!(parse_meta_hash(br#"{"hash":12345}"#), Some(12345));
        assert_eq!(parse_meta_hash(b"not json"), None);
        assert_eq!(parse_meta_hash(br#"{"hash":}"#), None);
    }

    #[test]
    fn an_unreachable_remote_is_a_miss_not_an_error() {
        // Port 1 on loopback refuses immediately; the fetch must answer
        // None promptly rather than hang or panic.
        let remote = Remote::new("http://127.0.0.1:1").expect("a plain http url");
        let key = crate::program_key(&[], "", "", "");
        assert!(remote.fetch(&key).is_none());
        assert!(!remote.store(&key, b"bytes"));
    }
}
