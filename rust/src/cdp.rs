// Daemonless, per-target CDP client (core/cdp.ts). One short connection per
// operation, bound to ONE target: over the broker's socket (the pipe, default)
// or a per-target WebSocket (BROWSER_AUTOMATION_CDP).
//
// Each connection gets a reader thread that hands whole messages to a channel,
// so every wait has a timeout and no async runtime is needed.

use crate::store::{cdp_host, endpoint_label, socket_path, uses_pipe};
use crate::util::{env_int, now_ms, sleep_ms, R};
use crate::ws;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

const PIPE_BROWSER: &str = "pipe:browser";

enum Writer {
    Ws(ws::WsWriter),
    Line(Box<dyn Conn>),
}

/// The write side of a broker connection, which can also hang the whole connection up.
trait Conn: Write + Send {
    fn hang_up(&self);
}
#[cfg(unix)]
impl Conn for std::os::unix::net::UnixStream {
    fn hang_up(&self) {
        let _ = self.shutdown(std::net::Shutdown::Both);
    }
}
#[cfg(windows)]
impl Conn for crate::win::PipeStream {
    fn hang_up(&self) {
        self.shutdown();
    }
}

pub struct Session {
    w: Writer,
    rx: Receiver<Option<String>>,
    next_id: u64,
    events: VecDeque<(String, Value)>,
    closed: bool,
}

pub const CLOSED: &str = "the browser connection closed (tab closed or Chrome quit)";

impl Session {
    fn write(&mut self, text: &str) -> bool {
        match &mut self.w {
            Writer::Ws(w) => w.send_text(text).is_ok(),
            Writer::Line(w) => w.write_all(format!("{text}\n").as_bytes()).and_then(|_| w.flush()).is_ok(),
        }
    }

    /// Send one command and wait for its answer (default timeout 30s in the TS CLI).
    pub fn send(&mut self, method: &str, params: Value, timeout_ms: u64) -> R<Value> {
        let id = self.start(method, params)?;
        self.answer(&[id], method, timeout_ms)?.ok_or_else(|| format!("CDP {method} timed out after {timeout_ms}ms"))
    }

    /// Send one command without waiting; `answer` reads what comes back.
    fn start(&mut self, method: &str, params: Value) -> R<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let params = if params.is_null() { json!({}) } else { params };
        let mut m = Map::new();
        m.insert("id".into(), json!(id));
        m.insert("method".into(), json!(method));
        m.insert("params".into(), params);
        if self.closed || !self.write(&Value::Object(m).to_string()) {
            return Err(CLOSED.into());
        }
        Ok(id)
    }

    /// The first answer to any of these commands, or None when none came in time.
    fn answer(&mut self, ids: &[u64], method: &str, timeout_ms: u64) -> R<Option<Value>> {
        let deadline = now_ms() + timeout_ms;
        loop {
            let left = deadline.saturating_sub(now_ms());
            if left == 0 {
                return Ok(None);
            }
            match self.rx.recv_timeout(Duration::from_millis(left)) {
                Ok(Some(text)) => {
                    let Ok(msg) = serde_json::from_str::<Value>(&text) else { continue };
                    if msg.get("id").and_then(|i| i.as_u64()).is_some_and(|i| ids.contains(&i)) {
                        if let Some(e) = msg.get("error") {
                            let detail = e.get("message").and_then(|m| m.as_str()).map(String::from).unwrap_or_else(|| e.to_string());
                            return Err(format!("{method}: {detail}"));
                        }
                        return Ok(Some(msg.get("result").cloned().unwrap_or(Value::Null)));
                    }
                    self.buffer(msg);
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    self.closed = true;
                    return Err(CLOSED.into());
                }
                Err(RecvTimeoutError::Timeout) => return Ok(None),
            }
        }
    }

    pub fn send30(&mut self, method: &str, params: Value) -> R<Value> {
        self.send(method, params, 30000)
    }

    fn buffer(&mut self, msg: Value) {
        if let Some(m) = msg.get("method").and_then(|m| m.as_str()) {
            let p = msg.get("params").cloned().unwrap_or(Value::Null);
            self.events.push_back((m.to_string(), p));
        }
    }

    /// Read (and buffer) everything that arrives until `deadline_ms`.
    pub fn pump_until(&mut self, deadline_ms: u64) {
        while !self.closed {
            let left = deadline_ms.saturating_sub(now_ms());
            if left == 0 {
                return;
            }
            match self.rx.recv_timeout(Duration::from_millis(left)) {
                Ok(Some(text)) => {
                    if let Ok(msg) = serde_json::from_str::<Value>(&text) {
                        self.buffer(msg)
                    }
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => self.closed = true,
                Err(RecvTimeoutError::Timeout) => return,
            }
        }
    }

    /// The first buffered or arriving event named `method`, within `timeout_ms`.
    pub fn wait_event(&mut self, method: &str, timeout_ms: u64) -> Option<Value> {
        let deadline = now_ms() + timeout_ms;
        loop {
            if let Some(i) = self.events.iter().position(|(m, _)| m == method) {
                return self.events.remove(i).map(|(_, p)| p);
            }
            if self.closed || now_ms() >= deadline {
                return None;
            }
            let left = deadline.saturating_sub(now_ms());
            match self.rx.recv_timeout(Duration::from_millis(left)) {
                Ok(Some(text)) => {
                    if let Ok(msg) = serde_json::from_str::<Value>(&text) {
                        self.buffer(msg)
                    }
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => self.closed = true,
                Err(RecvTimeoutError::Timeout) => return None,
            }
        }
    }

    /// Every event received so far, in order, emptying the buffer.
    pub fn take_events(&mut self) -> Vec<(String, Value)> {
        self.events.drain(..).collect()
    }

    pub fn close(self) {
        match self.w {
            Writer::Ws(mut w) => w.close(),
            // Hang up now. Dropping the writer alone would not: the reader thread
            // holds the same connection, so it stayed open (and the broker kept the
            // session attached) until the process exited.
            Writer::Line(w) => w.hang_up(),
        }
    }
}

/// A target has gone away (tab closed, or Chrome restarted -> new targetIds).
pub fn target_gone(target_id: &str) -> String {
    format!("target {target_id} not found on {} (tab closed or Chrome restarted)", endpoint_label())
}

#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub kind: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub ws: Option<String>,
    pub raw: Value,
}

impl Target {
    pub fn title(&self) -> &str {
        self.title.as_deref().unwrap_or("")
    }
    pub fn url(&self) -> &str {
        self.url.as_deref().unwrap_or("")
    }
}

/// Open a session to a webSocketDebuggerUrl, or to a `pipe:` endpoint (through the broker).
pub fn connect(ws_url: &str, timeout_ms: u64) -> R<Session> {
    if ws_url.starts_with("pipe:") {
        return connect_pipe(ws_url, timeout_ms);
    }
    let (w, mut r) = ws::connect(ws_url, timeout_ms)?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        while let Some(m) = r.next() {
            if tx.send(Some(m)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });
    Ok(Session { w: Writer::Ws(w), rx, next_id: 1, events: VecDeque::new(), closed: false })
}

#[cfg(unix)]
fn open_socket(path: &str) -> std::io::Result<(Box<dyn Conn>, Box<dyn std::io::Read + Send>)> {
    let s = std::os::unix::net::UnixStream::connect(path)?;
    let r = s.try_clone()?;
    Ok((Box::new(s), Box::new(r)))
}

/// The broker's named pipe, opened overlapped (win.rs), so the reader
/// thread's pending read never blocks a write on the same connection.
#[cfg(windows)]
fn open_socket(path: &str) -> std::io::Result<(Box<dyn Conn>, Box<dyn std::io::Read + Send>)> {
    let s = crate::win::PipeStream::connect(path)?;
    let r = s.clone();
    Ok((Box::new(s), Box::new(r)))
}

/// No broker at all on the socket, as opposed to one that does not answer.
pub fn nothing_listens() -> bool {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    matches!(open_socket(&socket_path()).map_err(|e| e.kind()), Err(NotFound | ConnectionRefused))
}

/// One connection to the broker, bound to one target (or to the browser).
fn connect_pipe(endpoint: &str, timeout_ms: u64) -> R<Session> {
    let attach = if endpoint == PIPE_BROWSER {
        json!({"attach": "browser"})
    } else {
        json!({"attach": "target", "targetId": &endpoint["pipe:target:".len()..]})
    };
    let sock = socket_path();
    let (mut w, r) = open_socket(&sock).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            format!("no browser on {sock} — run: browser-automation launch")
        }
        _ => format!("socket error on {sock}: {e}"),
    })?;
    w.write_all(format!("{attach}\n").as_bytes()).map_err(|e| format!("socket error on {sock}: {e}"))?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut br = BufReader::new(r);
        loop {
            let mut line = String::new();
            match br.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(Some(line.trim_end_matches('\n').to_string())).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = tx.send(None);
    });
    // The broker answers the handshake once the session exists.
    let deadline = now_ms() + timeout_ms;
    loop {
        let left = deadline.saturating_sub(now_ms());
        match rx.recv_timeout(Duration::from_millis(left.max(1))) {
            Ok(Some(line)) => {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(e) = msg.get("error") {
                    return Err(e.as_str().map(String::from).unwrap_or_else(|| e.to_string()));
                }
                return Ok(Session { w: Writer::Line(w), rx, next_id: 1, events: VecDeque::new(), closed: false });
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => return Err(CLOSED.into()),
            Err(RecvTimeoutError::Timeout) => {
                if now_ms() >= deadline {
                    return Err(format!("CDP connect timeout {timeout_ms}ms to {sock}"));
                }
            }
        }
    }
}

fn http_json(path: &str) -> R<Value> {
    let host = cdp_host();
    let (status, body) =
        ws::http_get(&format!("{host}{path}"), 15000).map_err(|e| format!("fetch failed: {e} ({host})"))?;
    if !(200..300).contains(&status) {
        return Err(format!("CDP HTTP {status} for {path} — is Chrome running with --remote-debugging-port? ({host})"));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

pub fn browser_ws_url() -> R<String> {
    if uses_pipe() {
        return Ok(PIPE_BROWSER.into());
    }
    let v = http_json("/json/version")?;
    Ok(v.get("webSocketDebuggerUrl").and_then(|x| x.as_str()).unwrap_or("").to_string())
}

/// `Browser.getVersion`'s product, from either transport.
pub fn browser_version(timeout_ms: u64) -> R<String> {
    if !uses_pipe() {
        let v = http_json("/json/version")?;
        return Ok(v.get("Browser").and_then(|x| x.as_str()).unwrap_or("").to_string());
    }
    with_browser_t(timeout_ms, |s| s.send("Browser.getVersion", json!({}), timeout_ms))
        .map(|v| v.get("product").and_then(|x| x.as_str()).unwrap_or("").to_string())
}

pub fn list_targets() -> R<Vec<Target>> {
    if !uses_pipe() {
        let v = http_json("/json/list")?;
        return Ok(v
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|t| Target {
                id: t.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
                kind: t.get("type").and_then(|x| x.as_str()).unwrap_or("").into(),
                title: t.get("title").and_then(|x| x.as_str()).map(String::from),
                url: t.get("url").and_then(|x| x.as_str()).map(String::from),
                ws: t.get("webSocketDebuggerUrl").and_then(|x| x.as_str()).map(String::from),
                raw: t,
            })
            .collect());
    }
    let r = with_browser(|s| s.send30("Target.getTargets", json!({})))?;
    let infos = r.get("targetInfos").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    Ok(infos
        .into_iter()
        .filter(|t| {
            let k = t.get("type").and_then(|x| x.as_str()).unwrap_or("");
            k != "browser_ui" && k != "browser"
        })
        .map(|t| {
            let id = t.get("targetId").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let title = t.get("title").and_then(|x| x.as_str()).map(String::from);
            let url = t.get("url").and_then(|x| x.as_str()).map(String::from);
            let kind = t.get("type").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let ws = format!("pipe:target:{id}");
            let mut raw = Map::new();
            raw.insert("id".into(), json!(id));
            raw.insert("type".into(), json!(kind));
            if let Some(x) = &title {
                raw.insert("title".into(), json!(x));
            }
            if let Some(x) = &url {
                raw.insert("url".into(), json!(x));
            }
            raw.insert("webSocketDebuggerUrl".into(), json!(ws));
            Target { id, kind, title, url, ws: Some(ws), raw: Value::Object(raw) }
        })
        .collect())
}

pub fn list_page_targets() -> R<Vec<Target>> {
    Ok(list_targets()?.into_iter().filter(|t| t.kind == "page").collect())
}

pub fn target_ws_url(target_id: &str) -> R<Option<String>> {
    Ok(list_targets()?.into_iter().find(|t| t.id == target_id).and_then(|t| t.ws))
}

pub fn with_page<T>(target_id: &str, f: impl FnOnce(&mut Session) -> R<T>) -> R<T> {
    let ws = target_ws_url(target_id)?.ok_or_else(|| target_gone(target_id))?;
    let mut s = connect(&ws, 15000)?;
    let r = f(&mut s);
    s.close();
    r
}

pub fn with_browser<T>(f: impl FnOnce(&mut Session) -> R<T>) -> R<T> {
    with_browser_t(15000, f)
}

pub fn with_browser_t<T>(timeout_ms: u64, f: impl FnOnce(&mut Session) -> R<T>) -> R<T> {
    let mut s = connect(&browser_ws_url()?, timeout_ms)?;
    let r = f(&mut s);
    s.close();
    r
}

/// Focus emulation + active lifecycle: trusted input lands without selecting the tab.
/// No Page.bringToFront here, and do not add it back (issue #28).
pub fn force_foreground(s: &mut Session) {
    let _ = s.send30("Emulation.setFocusEmulationEnabled", json!({"enabled": true}));
    let _ = s.send30("Page.setWebLifecycleState", json!({"state": "active"}));
}

/// Create a new tab in the BACKGROUND -> targetId.
pub fn create_tab(url: &str, timeout_ms: Option<u64>) -> R<String> {
    let t = timeout_ms.unwrap_or(30000);
    let r = with_browser_t(timeout_ms.unwrap_or(15000), |s| {
        s.send("Target.createTarget", json!({"url": url, "background": true}), t)
    })?;
    Ok(r.get("targetId").and_then(|x| x.as_str()).unwrap_or("").to_string())
}

/// Bring a target to the front of its window. This raises Chrome (see cdp.ts).
pub fn activate_tab(target_id: &str) -> R<()> {
    with_browser(|s| s.send30("Target.activateTarget", json!({"targetId": target_id}))).map(|_| ())
}

/// Ask Chrome to quit, the way its own menu does.
pub fn close_browser() -> R<()> {
    with_browser_t(3000, |s| {
        let _ = s.send("Browser.close", json!({}), 3000);
        Ok(())
    })
}

pub fn close_tab(target_id: &str) -> R<bool> {
    let r = with_browser(|s| s.send30("Target.closeTarget", json!({"targetId": target_id})))?;
    Ok(r.get("success").and_then(|x| x.as_bool()).unwrap_or(false))
}

pub fn exception_text(res: &Value) -> Option<String> {
    let e = res.get("exceptionDetails")?;
    let d = e
        .get("exception")
        .and_then(|x| x.get("description"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| e.get("text").and_then(|x| x.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("unknown");
    Some(d.to_string())
}

/// Evaluate in an existing session; returns the value by value.
pub fn eval_in(s: &mut Session, expression: &str, user_gesture: bool) -> R<Value> {
    let res = s.send30(
        "Runtime.evaluate",
        json!({"expression": expression, "returnByValue": true, "awaitPromise": true, "userGesture": user_gesture}),
    )?;
    if let Some(e) = exception_text(&res) {
        return Err(format!("page JS exception: {e}"));
    }
    Ok(res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
}

/// What to do about a page that does not answer, added to the bare timeout.
const NO_ANSWER: &str = "The page in this tab did not answer: it is still waiting for its site, busy, or crashed. goto with a page that works gets the tab back; try that before any restart.";

pub fn evaluate(target_id: &str, expression: &str, user_gesture: bool) -> R<Value> {
    with_page(target_id, |s| eval_in(s, expression, user_gesture))
        .map_err(|e| if e.contains("Runtime.evaluate timed out after ") { format!("{e}. {NO_ANSWER}") } else { e })
}

/// Re-evaluate until `ready(value)` or the timeout (5s, every 250ms). Returns the last value.
pub fn evaluate_until(target_id: &str, expression: &str, ready: impl Fn(&Value) -> bool) -> R<Value> {
    let deadline = now_ms() + 5000;
    let mut last = evaluate(target_id, expression, false)?;
    while !ready(&last) && now_ms() < deadline {
        sleep_ms(250);
        last = evaluate(target_id, expression, false)?;
    }
    Ok(last)
}

#[derive(Clone, Copy)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub mobile: bool,
}

/// Parse `WIDTHxHEIGHT` or `WIDTHxHEIGHT@SCALE`.
pub fn parse_viewport(spec: &str, mobile: bool) -> R<Viewport> {
    let bad = || format!("--viewport takes WIDTHxHEIGHT or WIDTHxHEIGHT@SCALE, e.g. 390x844@3 — not \"{spec}\"");
    let t = spec.trim();
    let (dims, scale) = match t.split_once('@') {
        Some((d, s)) => (d, Some(s)),
        None => (t, None),
    };
    let (w, h) = dims.split_once('x').ok_or_else(bad)?;
    let digits = |s: &str| (2..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(w) || !digits(h) {
        return Err(bad());
    }
    let scale = match scale {
        None => 1.0,
        Some(s) => {
            let ok = {
                let (a, b) = s.split_once('.').unwrap_or((s, "0"));
                !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
            };
            if !ok {
                return Err(bad());
            }
            s.parse::<f64>().map_err(|_| bad())?
        }
    };
    let (width, height): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
    if width > 10000 || height > 10000 {
        return Err(format!("--viewport {spec}: width and height are at most 10000"));
    }
    if !(scale > 0.0 && scale <= 5.0) {
        return Err(format!("--viewport {spec}: the scale is between 0 and 5"));
    }
    Ok(Viewport { width, height, scale, mobile })
}

/// How long to wait for a page's load event (BROWSER_AUTOMATION_NAV_TIMEOUT, default 30s).
pub fn nav_timeout() -> u64 {
    env_int("BROWSER_AUTOMATION_NAV_TIMEOUT", 30000)
}

/// Chrome answers once it has drawn a frame. In a background tab with nothing else going on that frame
/// can take seconds, or never come (the long run of 2 Jan 2027: 552 of 1,382 took over a second, 3 gave
/// up after 30), and making the tab act visible does not help. Asking again does, at once, every time:
/// so ask again after half a second and take whichever answer comes first.
fn shoot(s: &mut Session, params: Value) -> R<Value> {
    let m = "Page.captureScreenshot";
    let first = s.start(m, params.clone())?;
    if let Some(r) = s.answer(&[first], m, 500)? {
        return Ok(r);
    }
    let second = s.start(m, params)?;
    s.answer(&[first, second], m, 29500)?.ok_or_else(|| format!("CDP {m} timed out after 30000ms"))
}

pub fn capture_screenshot(target_id: &str, full_page: bool, viewport: Option<Viewport>, reload: bool) -> R<Vec<u8>> {
    with_page(target_id, |s| {
        if let Some(v) = viewport {
            s.send30(
                "Emulation.setDeviceMetricsOverride",
                json!({"width": v.width, "height": v.height, "deviceScaleFactor": v.scale, "mobile": v.mobile}),
            )?;
            if v.mobile {
                let _ = s.send30("Emulation.setTouchEmulationEnabled", json!({"enabled": true, "maxTouchPoints": 5}));
            }
            if reload {
                s.send30("Page.enable", json!({}))?;
                s.send30("Page.reload", json!({}))?;
                s.wait_event("Page.loadEventFired", nav_timeout());
            }
            // Not requestAnimationFrame: a background tab does not get frames.
            sleep_ms(400);
        }
        let r = shoot(s, json!({"format": "png", "captureBeyondViewport": full_page}));
        if viewport.is_some() {
            let _ = s.send30("Emulation.clearDeviceMetricsOverride", json!({}));
        }
        let r = r?;
        Ok(crate::util::b64_decode(r.get("data").and_then(|d| d.as_str()).unwrap_or("")))
    })
}

/// How a tab that even a navigation could not free reads in an error (see `navigate`).
const STUCK: &str = "the page in this tab is stuck";
pub fn is_stuck(e: &str) -> bool {
    e.starts_with(STUCK)
}

/// `Page.enable` for a command about to load something else itself: a load still waiting for its
/// site is stopped first, because Chrome holds the answer back until then (see `navigate`).
pub fn enable_page(s: &mut Session) -> R<()> {
    match s.send("Page.enable", json!({}), env_int("BROWSER_AUTOMATION_STUCK_AFTER", 5000)) {
        Err(e) if e.contains(" timed out after ") => {
            let _ = s.send("Page.stopLoading", json!({}), 2000);
            s.send30("Page.enable", json!({})).map(|_| ())
        }
        r => r.map(|_| ()),
    }
}

/// Navigate a page target and wait for load (or timeout). `loaded` says which.
///
/// A tab can be stuck on the page it has: a site that never answered, an open alert(), a script in
/// an endless loop. Chrome then holds back every command meant for the page, `Page.enable` with
/// them, so waiting for that answer first made each later `goto` fail until the whole browser was
/// restarted (found by the long run of 2 Jan 2027). `Page.navigate` is taken by the browser itself
/// and gets through, and leaving the page is what frees the tab in the first two cases. In the
/// third the next page can land in the same busy process: `goto` then opens another tab.
pub fn navigate(target_id: &str, url: &str) -> R<bool> {
    let timeout = nav_timeout();
    let quick = env_int("BROWSER_AUTOMATION_STUCK_AFTER", 5000);
    with_page(target_id, |s| {
        let timed_out = |e: &String| e.contains(" timed out after ");
        let held_back = match s.send("Page.enable", json!({}), quick) {
            Ok(_) => false,
            Err(e) if timed_out(&e) => true,
            Err(e) => return Err(e),
        };
        let limit = timeout.max(30000);
        let r = s.send("Page.navigate", json!({"url": url}), limit).map_err(|e| {
            if !timed_out(&e) {
                return e;
            }
            // Without this the tab goes on waiting for the site, and nothing in it answers.
            let _ = s.send("Page.stopLoading", json!({}), 2000);
            format!(
                "the site did not answer in {} s, so the load was stopped. The tab still has the page it had. For a slow site, set BROWSER_AUTOMATION_NAV_TIMEOUT (milliseconds) higher.",
                (limit + 500) / 1000
            )
        })?;
        if let Some(e) = r.get("errorText").and_then(|x| x.as_str()).filter(|x| !x.is_empty()) {
            return Err(format!("navigate failed: {e}"));
        }
        if held_back {
            s.send("Page.enable", json!({}), quick * 3)
                .map_err(|e| if timed_out(&e) { format!("{STUCK} and did not let go of it ({e})") } else { e })?;
            // The load event may have come before events were on: ask the page as well.
            let deadline = now_ms() + timeout;
            while now_ms() < deadline {
                if s.wait_event("Page.loadEventFired", 250).is_some() {
                    return Ok(true);
                }
                let state = s.send("Runtime.evaluate", json!({"expression": "document.readyState", "returnByValue": true}), quick);
                if state.ok().and_then(|v| v.pointer("/result/value").and_then(|x| x.as_str()).map(|x| x == "complete")) == Some(true) {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        // Unlike the TS version there is no stray timer to clear: this returns the
        // moment the event lands (see the note on the 30s exit leak in cdp.ts).
        Ok(s.wait_event("Page.loadEventFired", timeout).is_some())
    })
}
