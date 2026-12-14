// A minimal WebSocket client (RFC 6455, client side, text frames) and HTTP GET,
// for the port transport (BROWSER_AUTOMATION_CDP). Enough for Chrome's DevTools
// endpoint: masked text frames out, text/continuation/ping/close in.

use crate::util::{b64_encode, random_hex, R};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(url: &str) -> R<Url> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| format!("unsupported URL (only ws:// and http://): {url}"))?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rfind(':') {
        Some(i) if !hostport.ends_with(']') => (&hostport[..i], hostport[i + 1..].parse().map_err(|_| format!("bad port in {url}"))?),
        _ => (hostport, 80),
    };
    Ok(Url { host: host.trim_matches(|c| c == '[' || c == ']').to_string(), port, path: path.to_string() })
}

fn connect_tcp(u: &Url, timeout: Duration) -> R<TcpStream> {
    let addrs = (u.host.as_str(), u.port).to_socket_addrs().map_err(|e| e.to_string())?;
    let mut last = String::from("no address");
    for a in addrs {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// GET a URL and return (status, body).
pub fn http_get(url: &str, timeout_ms: u64) -> R<(u16, String)> {
    let u = parse_url(url)?;
    let t = Duration::from_millis(timeout_ms);
    let mut s = connect_tcp(&u, t)?;
    let _ = s.set_read_timeout(Some(t));
    write!(s, "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n", u.path, u.host, u.port).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(s);
    let mut status_line = String::new();
    r.read_line(&mut status_line).map_err(|e| e.to_string())?;
    let status: u16 = status_line.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok();
            }
        }
    }
    let mut body = Vec::new();
    match len {
        Some(n) => {
            body.resize(n, 0);
            r.read_exact(&mut body).map_err(|e| e.to_string())?;
        }
        None => {
            r.read_to_end(&mut body).map_err(|e| e.to_string())?;
        }
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

pub struct WsWriter(TcpStream);

impl WsWriter {
    pub fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        write_frame(&mut self.0, 0x1, text.as_bytes())
    }
    pub fn close(&mut self) {
        let _ = write_frame(&mut self.0, 0x8, &[]);
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

fn write_frame(s: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut f = Vec::with_capacity(payload.len() + 14);
    f.push(0x80 | opcode);
    let n = payload.len();
    if n < 126 {
        f.push(0x80 | n as u8);
    } else if n < 65536 {
        f.push(0x80 | 126);
        f.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend_from_slice(&(n as u64).to_be_bytes());
    }
    let mask: [u8; 4] = {
        let h = random_hex(8);
        let v = u32::from_str_radix(&h, 16).unwrap_or(0x1234_5678);
        v.to_be_bytes()
    };
    f.extend_from_slice(&mask);
    f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&f)
}

/// Open a WebSocket; returns the writer and a blocking reader of whole text messages.
pub fn connect(url: &str, timeout_ms: u64) -> R<(WsWriter, WsReader)> {
    let u = parse_url(url)?;
    let t = Duration::from_millis(timeout_ms);
    let mut s = connect_tcp(&u, t).map_err(|_| format!("WebSocket error connecting to {url}"))?;
    let key = b64_encode(random_hex(16).as_bytes());
    write!(
        s,
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        u.path, u.host, u.port, key
    )
    .map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(t));
    // Read the handshake response byte by byte, so no frame bytes are swallowed.
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => head.push(b[0]),
            Ok(_) => return Err(format!("WebSocket error connecting to {url}")),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                return Err(format!("CDP connect timeout {timeout_ms}ms to {url}"))
            }
            Err(_) => return Err(format!("WebSocket error connecting to {url}")),
        }
        if head.len() > 16384 {
            return Err(format!("WebSocket error connecting to {url}"));
        }
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        return Err(format!("WebSocket error connecting to {url}"));
    }
    let _ = s.set_read_timeout(None);
    let w = s.try_clone().map_err(|e| e.to_string())?;
    Ok((WsWriter(w), WsReader { s, pong: None }))
}

pub struct WsReader {
    s: TcpStream,
    pong: Option<TcpStream>,
}

impl WsReader {
    /// The next whole text message, or None when the connection ends.
    pub fn next(&mut self) -> Option<String> {
        let mut msg: Vec<u8> = Vec::new();
        loop {
            let mut h = [0u8; 2];
            self.s.read_exact(&mut h).ok()?;
            let fin = h[0] & 0x80 != 0;
            let op = h[0] & 0x0f;
            let masked = h[1] & 0x80 != 0;
            let mut len = (h[1] & 0x7f) as u64;
            if len == 126 {
                let mut x = [0u8; 2];
                self.s.read_exact(&mut x).ok()?;
                len = u16::from_be_bytes(x) as u64;
            } else if len == 127 {
                let mut x = [0u8; 8];
                self.s.read_exact(&mut x).ok()?;
                len = u64::from_be_bytes(x);
            }
            let mut mask = [0u8; 4];
            if masked {
                self.s.read_exact(&mut mask).ok()?;
            }
            let mut payload = vec![0u8; len as usize];
            self.s.read_exact(&mut payload).ok()?;
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }
            }
            match op {
                0x8 => return None,
                0x9 => {
                    if self.pong.is_none() {
                        self.pong = self.s.try_clone().ok();
                    }
                    if let Some(p) = self.pong.as_mut() {
                        let _ = write_frame(p, 0xA, &payload);
                    }
                }
                0xA => {}
                _ => {
                    msg.extend_from_slice(&payload);
                    if fin {
                        return Some(String::from_utf8_lossy(&msg).into_owned());
                    }
                }
            }
        }
    }
}
