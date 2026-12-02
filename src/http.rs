//! A small HTTP/1.1 server on std's TcpListener: one thread per connection,
//! `Connection: close`, request bodies up to 1 MB, and long-lived responses
//! for the event stream. Enough for a handful of phones on a LAN, with
//! nothing extra to depend on.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 48;

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub peer: SocketAddr,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn bearer(&self) -> Option<&str> {
        let h = self.header("authorization")?;
        let (kind, tok) = h.split_once(' ')?;
        kind.eq_ignore_ascii_case("bearer").then(|| tok.trim())
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        if self.body.is_empty() {
            return serde_json::from_str("{}").map_err(|e| format!("Missing request body: {e}"));
        }
        serde_json::from_slice(&self.body).map_err(|e| format!("That request wasn't valid: {e}"))
    }
}

pub type Streamer = Box<dyn FnOnce(&mut TcpStream) + Send>;

pub enum Body {
    Bytes(Vec<u8>),
    /// Headers are written first, then the closure owns the connection.
    Stream(Streamer),
}

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Body,
    pub headers: Vec<(String, String)>,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: Vec<u8>) -> Response {
        Response {
            status,
            content_type: content_type.into(),
            body: Body::Bytes(body),
            headers: vec![],
        }
    }

    pub fn json(status: u16, v: &serde_json::Value) -> Response {
        Response::new(
            status,
            "application/json; charset=utf-8",
            v.to_string().into_bytes(),
        )
    }

    pub fn error(status: u16, msg: &str) -> Response {
        Response::json(status, &serde_json::json!({"ok": false, "error": msg}))
    }

    pub fn with_header(mut self, k: &str, v: &str) -> Response {
        self.headers.push((k.into(), v.into()));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

/// Reads one request with hard limits: the head may be at most 16 KB and
/// the whole request has to arrive within 10 seconds, however slowly the
/// bytes trickle in.
fn read_request(stream: &TcpStream, peer: SocketAddr) -> Result<Request, (u16, &'static str)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut s = stream;
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > MAX_HEAD {
            return Err((413, "request headers too large"));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err((408, "request took too long"));
        }
        let _ = stream.set_read_timeout(Some(left));
        let n = s
            .read(&mut chunk)
            .map_err(|_| (408, "couldn't read the request"))?;
        if n == 0 {
            return Err((400, "connection closed"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if head_end > MAX_HEAD {
        return Err((413, "request headers too large"));
    }
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| (400, "bad request head"))?;
    let lines: Vec<&str> = head.split("\r\n").filter(|l| !l.is_empty()).collect();
    let first = lines.first().ok_or((400, "empty request"))?;
    let mut parts = first.split_whitespace();
    let method = parts.next().ok_or((400, "bad request line"))?.to_string();
    let target = parts.next().ok_or((400, "bad request line"))?;
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();
    let headers: Vec<(String, String)> = lines[1..]
        .iter()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    if headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("transfer-encoding"))
    {
        return Err((400, "chunked requests aren't supported"));
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| v.parse().map_err(|_| (400, "bad content length")))
        .transpose()?
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err((413, "request body too large"));
    }
    let mut body: Vec<u8> = buf[head_end..].iter().take(len).copied().collect();
    while body.len() < len {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err((408, "request took too long"));
        }
        let _ = stream.set_read_timeout(Some(left));
        let want = (len - body.len()).min(chunk.len());
        let n = s
            .read(&mut chunk[..want])
            .map_err(|_| (400, "request body cut short"))?;
        if n == 0 {
            return Err((400, "request body cut short"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Request {
        method,
        path,
        headers,
        body,
        peer,
    })
}

fn write_response(stream: &mut TcpStream, r: Response) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nConnection: close\r\n",
        r.status,
        reason(r.status),
        r.content_type
    );
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    match r.body {
        Body::Bytes(b) => {
            head.push_str(&format!("Content-Length: {}\r\n\r\n", b.len()));
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&b);
        }
        Body::Stream(f) => {
            head.push_str("Cache-Control: no-store\r\n\r\n");
            if stream.write_all(head.as_bytes()).is_ok() {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                f(stream);
            }
        }
    }
    let _ = stream.flush();
}

/// Serves until `stop` is set (checked between connections). The handler
/// runs on the connection's own thread.
pub fn serve<H>(listener: TcpListener, handler: Arc<H>, stop: Arc<AtomicBool>)
where
    H: Fn(Request) -> Response + Send + Sync + 'static,
{
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(mut stream) = stream else { continue };
        let Ok(peer) = stream.peer_addr() else {
            continue;
        };
        if open.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            write_response(&mut stream, Response::error(503, "Too many connections."));
            continue;
        }
        open.fetch_add(1, Ordering::Relaxed);
        let h = handler.clone();
        let open2 = open.clone();
        let spawned = std::thread::Builder::new()
            .name("http".into())
            .stack_size(1024 * 1024)
            .spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                let resp = match read_request(&stream, peer) {
                    Ok(req) => h(req),
                    Err((code, msg)) => Response::error(code, msg),
                };
                write_response(&mut stream, resp);
                open2.fetch_sub(1, Ordering::Relaxed);
            });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_with_body_and_bearer() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let h = Arc::new(|r: Request| {
            let v: serde_json::Value = r.json().unwrap_or_default();
            Response::json(
                200,
                &serde_json::json!({"path": r.path, "tok": r.bearer(), "x": v["x"]}),
            )
        });
        std::thread::spawn(move || serve(l, h, stop));
        let mut s = TcpStream::connect(addr).unwrap();
        let body = r#"{"x":5}"#;
        write!(
            s,
            "POST /api/thing?q=1 HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer abc\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.contains(r#""path":"/api/thing""#), "{out}");
        assert!(
            out.contains(r#""tok":"abc""#) && out.contains(r#""x":5"#),
            "{out}"
        );
    }

    #[test]
    fn endless_header_line_is_cut_off() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let h = Arc::new(|_r: Request| Response::json(200, &serde_json::json!({})));
        std::thread::spawn(move || serve(l, h, stop));
        let mut s = TcpStream::connect(addr).unwrap();
        let junk = vec![b'a'; 40 * 1024];
        let _ = s.write_all(b"GET / HTTP/1.1\r\nX: ");
        let _ = s.write_all(&junk);
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    }

    #[test]
    fn oversized_body_is_refused() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let h = Arc::new(|_r: Request| Response::json(200, &serde_json::json!({})));
        std::thread::spawn(move || serve(l, h, stop));
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    }
}
