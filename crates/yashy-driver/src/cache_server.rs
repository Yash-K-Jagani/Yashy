//! `yashyc cache serve`: a read-through remote cache server on loopback.
//!
//! The server is a plain HTTP front over one local cache store: clients
//! `GET /<key>/ir.ll` + `GET /<key>/meta.json` on a local miss and
//! `PUT /<key>/ir.ll` after a local build (see `yashy_cache::remote`).
//! It binds `127.0.0.1` only, creates nothing outside its store
//! directory, and a malformed request is a 404, never a panic. Port 0
//! asks the OS for a free port and prints the chosen one, which is how
//! the test starts it safely.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use yashy_cache::{CacheKey, Store};

/// Serve the store at `root` on `127.0.0.1:port` until killed. Blocks;
/// the caller (the `cache serve` verb) owns the process lifetime.
pub fn serve(root: PathBuf, port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let actual = listener.local_addr()?;
    println!("yashyc cache server listening on http://{actual}");
    let _ = std::io::stdout().flush();
    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                let root = root.clone();
                std::thread::spawn(move || {
                    let _ = handle(stream, &root);
                });
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

/// One request on one connection: read the header block and any body,
/// route it, answer, and close (every response is `Connection: close`).
fn handle(mut stream: TcpStream, root: &Path) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length.min(1 << 26)];
    reader.read_exact(&mut body)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let (status, payload) = route(root, method, path, &body);
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        400 => "Bad Request",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.0 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    Ok(())
}

/// Route one request against the store at `root`.
///
/// The path's last two segments name the entry (`/<key>/ir.ll` or
/// `/<key>/meta.json`), so a client base URL may carry any prefix.
/// Anything else — an unknown file, a key that is not 64 hex digits, an
/// unknown method — is a 404: the remote protocol has no other answers.
fn route(root: &Path, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    let Some((hex, file)) = (match segments.as_slice() {
        [.., hex, file] => Some((*hex, *file)),
        _ => None,
    }) else {
        return (404, Vec::new());
    };
    let Some(key) = CacheKey::from_hex(hex) else {
        return (404, Vec::new());
    };
    let Ok(store) = Store::open_at(root.to_path_buf()) else {
        return (500, Vec::new());
    };
    match (method, file) {
        ("GET", "ir.ll") => match store.get(&key).and_then(|path| std::fs::read(path).ok()) {
            Some(bytes) => (200, bytes),
            None => (404, Vec::new()),
        },
        ("GET", "meta.json") => {
            if store.get(&key).is_none() {
                return (404, Vec::new());
            }
            match std::fs::read(root.join(key.hex()).join("meta.json")) {
                Ok(bytes) => (200, bytes),
                Err(_) => (404, Vec::new()),
            }
        }
        ("PUT", "ir.ll") => match store.put(&key, body) {
            Ok(_) => (200, Vec::new()),
            Err(_) => (500, Vec::new()),
        },
        _ => (404, Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "yashy-cache-server-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn put_then_get_round_trips_through_the_routes() {
        let root = temp_root("roundtrip");
        let key = CacheKey::from_hex(&"ab".repeat(32)).expect("64 hex digits");
        let (status, _) = route(&root, "PUT", &format!("/{}/ir.ll", key.hex()), b"payload");
        assert_eq!(status, 200);
        let (status, bytes) = route(&root, "GET", &format!("/{}/ir.ll", key.hex()), b"");
        assert_eq!(status, 200);
        assert_eq!(bytes, b"payload");
        let (status, meta) = route(&root, "GET", &format!("/{}/meta.json", key.hex()), b"");
        assert_eq!(status, 200);
        assert!(!meta.is_empty());
        // A prefix on the base URL does not change the entry naming.
        let (status, _) = route(&root, "GET", &format!("/team/{}/ir.ll", key.hex()), b"");
        assert_eq!(status, 200);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_keys_files_and_methods_are_404() {
        let root = temp_root("unknown");
        let key = CacheKey::from_hex(&"00".repeat(32)).expect("64 hex digits");
        assert_eq!(route(&root, "GET", &format!("/{}/ir.ll", key.hex()), b"").0, 404);
        assert_eq!(route(&root, "DELETE", &format!("/{}/ir.ll", key.hex()), b"").0, 404);
        assert_eq!(route(&root, "GET", "/nonsense", b"").0, 404);
        assert_eq!(route(&root, "GET", "/zz/ir.ll", b"").0, 404);
        let _ = std::fs::remove_dir_all(&root);
    }
}
