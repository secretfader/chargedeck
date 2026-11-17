//! A small HTTP API, so something other than this machine can reach the
//! record.
//!
//! Written by hand rather than pulled in. The surface is four routes and a
//! bearer token, and a web framework would be most of the build time and all
//! of the dependency tree for something this size. The rest of this binary
//! parses its own arguments for the same reason.
//!
//! # What it is for
//!
//! A phone scanning a serial off a battery. The charger reports nothing that
//! separates two packs of the same shape, so a scanned label is the only
//! identity here that is read rather than inferred, and the phone is the
//! thing with a camera.
//!
//! # Why it needs a token
//!
//! It listens on the network, not on the loopback, because a phone is not
//! this machine. Anything that can reach the port can otherwise read what is
//! on the charger and file charges against the wrong battery. The token is
//! generated once, kept beside the record, and shown as a QR code to pair a
//! phone, which is the same gesture the rest of this feature is built on.

use std::sync::Arc;
use std::time::Duration;

use chargedeck_history::Ledger;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use crate::stamp;

/// The longest request this will read, headers and body together.
///
/// A bind is a few dozen bytes. Anything approaching this is not a client of
/// ours, and reading it would be lending memory to whoever asked.
const MAX_REQUEST: usize = 8 * 1024;

/// How long a connection may take to say what it wants.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// What the server needs to answer.
pub struct Serving {
    /// The record, shared with the agent that is writing to it.
    pub ledger: Arc<Mutex<Option<Ledger>>>,
    /// Where the current reading is kept.
    pub state_file: String,
    /// Where the computed figures are kept.
    pub metrics_file: String,
    /// What a caller must present.
    pub token: String,
}

/// Read the shared token, making one the first time.
///
/// Kept beside the record rather than in the source or an environment
/// variable, so that it survives a rebuild and never ends up in the
/// repository. Thirty two hex characters from the system's own randomness,
/// which is plenty for something that only has to resist being guessed over
/// a home network.
pub fn token(directory: &std::path::Path) -> Result<String, String> {
    let path = directory.join("token");
    if let Ok(found) = std::fs::read_to_string(&path) {
        let found = found.trim().to_string();
        if !found.is_empty() {
            return Ok(found);
        }
    }

    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut bytes))
        .map_err(|error| format!("could not make a token: {error}"))?;
    let made: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    std::fs::create_dir_all(directory)
        .and_then(|_| std::fs::write(&path, &made))
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    // Nobody else's business, including other accounts on this machine.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).ok();
    }
    Ok(made)
}

/// Listen until the process stops.
pub async fn run(port: u16, serving: Arc<Serving>) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|error| format!("could not listen on port {port}: {error}"))?;
    println!("Serving the record on port {port}.");

    loop {
        let (stream, from) = match listener.accept().await {
            Ok(pair) => pair,
            // One failed accept is not a reason to stop serving.
            Err(error) => {
                eprintln!("serve: {error}");
                continue;
            }
        };
        let serving = Arc::clone(&serving);
        tokio::spawn(async move {
            if let Err(error) = answer(stream, serving).await {
                eprintln!("serve: {from}: {error}");
            }
        });
    }
}

/// Read one request and answer it.
async fn answer(mut stream: TcpStream, serving: Arc<Serving>) -> Result<(), String> {
    let request = match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(request)) => request,
        Ok(Err(error)) => {
            reply(&mut stream, 400, &problem(&error)).await?;
            return Ok(());
        }
        Err(_) => {
            reply(&mut stream, 408, &problem("took too long to ask")).await?;
            return Ok(());
        }
    };

    // Everything needs the token except the liveness check, which exists so
    // a phone can tell "wrong address" from "wrong token".
    let open = request.method == "GET" && request.path == "/v1/hello";
    if !open
        && !request
            .bearer
            .as_deref()
            .is_some_and(|given| secret_eq(given, &serving.token))
    {
        reply(&mut stream, 401, &problem("that token is not the one")).await?;
        return Ok(());
    }

    let (status, body) = route(&request, &serving).await;
    reply(&mut stream, status, &body).await
}

/// Work out what was asked and answer it.
async fn route(request: &Request, serving: &Serving) -> (u16, String) {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/v1/hello") => (
            200,
            serde_json::json!({
                "chargedeck": env!("CARGO_PKG_VERSION"),
                "at": stamp::now(),
            })
            .to_string(),
        ),
        ("GET", "/v1/state") => match std::fs::read_to_string(&serving.state_file) {
            Ok(body) => (200, body),
            Err(error) => (503, problem(&format!("no reading yet: {error}"))),
        },
        ("GET", "/v1/packs") => match std::fs::read_to_string(&serving.metrics_file) {
            Ok(body) => (200, body),
            Err(error) => (503, problem(&format!("no figures yet: {error}"))),
        },
        ("POST", "/v1/bind") => bind(&request.body, serving).await,
        _ => (404, problem("no such route")),
    }
}

/// Take a scanned serial and say what it turned out to mean.
async fn bind(body: &str, serving: &Serving) -> (u16, String) {
    let asked: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => return (400, problem(&format!("that is not JSON: {error}"))),
    };
    let Some(serial) = asked.get("serial").and_then(|value| value.as_str()) else {
        return (400, problem("a bind needs a serial"));
    };
    let channel = asked
        .get("channel")
        .and_then(|value| value.as_u64())
        .and_then(|value| u8::try_from(value).ok());

    let mut held = serving.ledger.lock().await;
    let Some(ledger) = held.as_mut() else {
        return (503, problem("the record is not open"));
    };

    match ledger.scan(serial, channel, stamp::unix_now()) {
        Ok(outcome) => (200, describe(ledger, &outcome)),
        Err(error) => (400, problem(&error.to_string())),
    }
}

/// Put a scan's outcome into JSON a phone can act on.
fn describe(ledger: &Ledger, outcome: &chargedeck_history::Scanned) -> String {
    use chargedeck_history::Scanned;

    let named = |id: &str| {
        ledger
            .packs()
            .get(id)
            .map(|pack| pack.name.clone())
            .unwrap_or_else(|| id.to_string())
    };

    match outcome {
        Scanned::Attached {
            pack,
            channel,
            session,
            fresh,
        } => serde_json::json!({
            "outcome": "attached",
            "pack": pack,
            "name": named(pack),
            "channel": channel,
            "session": session,
            "fresh": fresh,
        })
        .to_string(),
        Scanned::Waiting {
            pack,
            channel,
            fresh,
        } => serde_json::json!({
            "outcome": "waiting",
            "pack": pack,
            "name": named(pack),
            "channel": channel,
            "fresh": fresh,
        })
        .to_string(),
        // The one case the phone has to do something about: ask.
        Scanned::Ambiguous { channels } => serde_json::json!({
            "outcome": "ambiguous",
            "channels": channels,
        })
        .to_string(),
    }
}

/// One parsed request, reduced to what the routes need.
#[derive(Debug, Default)]
struct Request {
    method: String,
    path: String,
    bearer: Option<String>,
    body: String,
}

/// Read a request off the wire.
async fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];

    // Headers first, up to the blank line.
    let head_end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > MAX_REQUEST {
            return Err("that request is too long".to_string());
        }
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("the connection closed mid request".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };

    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
    let mut lines = head.lines();
    let start = lines.next().ok_or("an empty request")?;
    let mut parts = start.split_whitespace();
    let method = parts.next().ok_or("no method")?.to_string();
    let target = parts.next().ok_or("no path")?;
    // Query strings are not used, and keeping one would let a route match
    // something its author never looked at.
    let path = target.split('?').next().unwrap_or(target).to_string();

    let mut bearer = None;
    let mut length = 0usize;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "authorization" => {
                bearer = value
                    .strip_prefix("Bearer ")
                    .or_else(|| value.strip_prefix("bearer "))
                    .map(|token| token.trim().to_string());
            }
            "content-length" => length = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    if length > MAX_REQUEST {
        return Err("that body is too long".to_string());
    }

    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < length {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }

    Ok(Request {
        method,
        path,
        bearer,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

/// Write a JSON reply and hang up.
async fn reply(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        408 => "Request Timeout",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    stream
        .write_all(body.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())
}

/// An error, in the shape every other reply has.
fn problem(why: &str) -> String {
    serde_json::json!({ "error": why }).to_string()
}

/// Compare two tokens without letting the time taken say how much matched.
fn secret_eq(given: &str, wanted: &str) -> bool {
    if given.len() != wanted.len() {
        return false;
    }
    given
        .bytes()
        .zip(wanted.bytes())
        .fold(0u8, |differs, (a, b)| differs | (a ^ b))
        == 0
}

/// Find a byte sequence, for splitting headers from the body.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_compared_without_leaking_how_much_matched() {
        assert!(secret_eq("abc123", "abc123"));
        assert!(!secret_eq("abc123", "abc124"));
        assert!(!secret_eq("abc", "abc123"));
        assert!(!secret_eq("", "abc"));
        assert!(secret_eq("", ""));
    }

    #[test]
    fn the_blank_line_between_headers_and_body_is_found() {
        assert_eq!(find(b"GET / HTTP/1.1\r\n\r\nbody", b"\r\n\r\n"), Some(14));
        assert_eq!(find(b"no blank line", b"\r\n\r\n"), None);
    }

    #[test]
    fn an_error_looks_like_every_other_reply() {
        let value: serde_json::Value = serde_json::from_str(&problem("no such route")).unwrap();
        assert_eq!(value["error"], "no such route");
    }
}
