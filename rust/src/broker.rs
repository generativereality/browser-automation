// The pipe broker (core/broker.ts): owns Chrome's DevTools pipe (fds 3/4,
// NUL-delimited JSON) and serves it to this OS user only: on a Unix socket in a
// 0700 directory, or on Windows on a named pipe with a random name recorded in
// this user's state file. Same wire protocol as the TS broker, so either CLI
// can talk to either broker:
//
//   client -> broker   {"attach":"browser"} | {"attach":"target","targetId":…}\n
//   broker -> client   {"attached":true}\n   (or {"error":"…"}\n and hang up)
//   then CDP JSON, one message per line, ids rewritten so connections never collide.
//
// Threads instead of an event loop: one reads Chrome's pipe, one accepts, one
// per connection, and the main thread waits for Chrome to exit.

use crate::util::R;

pub struct BrokerOptions {
    pub chrome: String,
    pub profile: String,
    pub dir: String,
    pub socket: String,
    pub log: String,
    pub allowlist: Option<(String, Option<String>)>,
}

pub const NO_AUTOMATION_MARK: &str = "--disable-blink-features=AutomationControlled";

/// Without a window on macOS and Windows: opening the startup window is the one moment Chrome takes
/// the screen from the app the person is using, however it is started (issue #25). A background tab
/// opened later makes the window behind it. Measured: scripts/ci/cold-launch-front.mjs.
pub const STARTS_WITHOUT_WINDOW: bool = cfg!(any(target_os = "macos", windows));
pub const STARTUP_ARG: &str = if STARTS_WITHOUT_WINDOW { "--no-startup-window" } else { "about:blank" };

pub fn chrome_args(profile: &str) -> Vec<String> {
    vec![
        "--remote-debugging-pipe".into(),
        NO_AUTOMATION_MARK.into(),
        format!("--user-data-dir={profile}"),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
    // Background tabs are where the automation works (every session's tab opens in the
    // background), and Chrome throttles them: timers once a second, lower renderer priority.
    // Measured on 18 Dec 2026: a background `goto` of a tiny local page took 1.0 or 4.0 s
    // instead of ~20 ms. Playwright and Puppeteer pass the same two switches.
        "--disable-background-timer-throttling".into(),
        "--disable-renderer-backgrounding".into(),
        STARTUP_ARG.into(),
    ]
}

pub use imp::run_broker;

/// What differs between the Unix socket + fds and the named pipe + handles.
#[cfg(unix)]
mod sys {
    use super::BrokerOptions;
    use std::fs::{self, File};
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub type Stream = UnixStream;
    pub struct Listener(UnixListener);
    pub struct Chrome(std::process::Child);

    pub static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    pub fn on_stop_signals() {
        unsafe {
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        }
    }

    pub fn clone(s: &Stream) -> std::io::Result<Stream> {
        s.try_clone()
    }
    pub fn hang_up(s: &Stream) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    pub fn peer_gone(sock: &Stream) -> bool {
        use std::os::fd::AsRawFd;
        let mut b = [0u8; 1];
        let n = unsafe { libc::recv(sock.as_raw_fd(), b.as_mut_ptr() as *mut libc::c_void, 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        n == 0
    }
    pub fn answers(path: &str) -> bool {
        UnixStream::connect(path).is_ok()
    }
    /// This user only, whatever the umask says.
    pub fn private(path: &str, mode: u32) {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    pub fn prepare(o: &BrokerOptions) {
        unsafe {
            libc::umask(0o077);
        }
        let sock_dir = std::path::Path::new(&o.socket).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        for d in [o.dir.clone(), sock_dir] {
            let _ = fs::create_dir_all(&d);
            private(&d, 0o700);
        }
    }
    /// A socket left behind by a broker that died is removed; a live one refuses.
    pub fn clear_stale(socket: &str) -> Result<(), String> {
        if std::path::Path::new(socket).exists() {
            if answers(socket) {
                return Err(format!("a broker is already serving {socket}"));
            }
            let _ = fs::remove_file(socket);
        }
        Ok(())
    }
    pub fn listen(socket: &str) -> std::io::Result<Listener> {
        let l = UnixListener::bind(socket)?;
        private(socket, 0o600);
        Ok(Listener(l))
    }
    impl Listener {
        pub fn accept(&mut self) -> std::io::Result<Stream> {
            self.0.accept().map(|(s, _)| s)
        }
    }
    pub fn remove_socket(socket: &str) {
        let _ = fs::remove_file(socket);
    }

    fn pipe_pair() -> (RawFd, RawFd) {
        let mut fds = [0 as RawFd; 2];
        unsafe {
            libc::pipe(fds.as_mut_ptr());
        }
        (fds[0], fds[1])
    }

    fn cloexec(fd: RawFd) {
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }

    /// Chrome with fd 3 (it reads our commands) and fd 4 (it writes its answers).
    pub fn spawn_chrome(chrome: &str, args: &[String], log: &File) -> std::io::Result<(Chrome, File, File)> {
        let (c_read, p_write) = pipe_pair();
        let (p_read, c_write) = pipe_pair();
        cloexec(p_write);
        cloexec(p_read);
        let mut cmd = std::process::Command::new(chrome);
        cmd.args(args).stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log.try_clone()?);
        unsafe {
            cmd.pre_exec(move || {
                // Move both ends clear of 3/4 first, then into place (dup2 clears CLOEXEC).
                let a = libc::fcntl(c_read, libc::F_DUPFD, 10);
                let b = libc::fcntl(c_write, libc::F_DUPFD, 10);
                if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(a);
                libc::close(b);
                Ok(())
            });
        }
        let spawned = cmd.spawn();
        unsafe {
            libc::close(c_read);
            libc::close(c_write);
        }
        match spawned {
            Ok(c) => Ok((Chrome(c), unsafe { File::from_raw_fd(p_write) }, unsafe { File::from_raw_fd(p_read) })),
            Err(e) => {
                unsafe {
                    libc::close(p_write);
                    libc::close(p_read);
                }
                Err(e)
            }
        }
    }
    impl Chrome {
        pub fn pid(&self) -> i64 {
            self.0.id() as i64
        }
        pub fn wait(&mut self) {
            let _ = self.0.wait();
        }
    }
}

#[cfg(windows)]
mod sys {
    use super::BrokerOptions;
    use crate::win::{self, PipeListener, PipeStream};
    use std::fs::{self, File};
    use std::sync::atomic::{AtomicBool, Ordering};

    pub type Stream = PipeStream;
    pub type Listener = PipeListener;
    pub struct Chrome(win::Proc);

    pub static STOP: AtomicBool = AtomicBool::new(false);
    pub fn on_stop_signals() {
        win::on_console_stop(|| STOP.store(true, Ordering::SeqCst));
    }

    pub fn clone(s: &Stream) -> std::io::Result<Stream> {
        Ok(s.clone())
    }
    pub fn hang_up(s: &Stream) {
        s.shutdown();
    }
    pub fn peer_gone(s: &Stream) -> bool {
        s.peer_gone()
    }
    pub fn answers(name: &str) -> bool {
        PipeStream::connect(name).is_ok()
    }
    /// Files under the user's profile are already the user's own.
    pub fn private(_path: &str, _mode: u32) {}
    pub fn prepare(o: &BrokerOptions) {
        let _ = fs::create_dir_all(&o.dir);
    }
    /// A pipe has no file to leave behind; its name is new each start.
    pub fn clear_stale(_socket: &str) -> Result<(), String> {
        Ok(())
    }
    pub fn listen(name: &str) -> std::io::Result<Listener> {
        PipeListener::bind(name)
    }
    pub fn remove_socket(_name: &str) {}

    pub fn spawn_chrome(chrome: &str, args: &[String], log: &File) -> std::io::Result<(Chrome, File, File)> {
        let (p, to, from) = win::spawn_with_devtools_pipe(chrome, args, log)?;
        Ok((Chrome(p), to, from))
    }
    impl Chrome {
        pub fn pid(&self) -> i64 {
            self.0.pid as i64
        }
        pub fn wait(&mut self) {
            self.0.wait();
        }
    }
}

mod imp {
    use super::sys::{self, Stream, STOP};
    use super::*;
    use crate::allowlist::{decide, load_allowlist};
    use crate::util::{alive, iso_now, kill, pid, sleep_ms, SIGKILL};
    use serde_json::{json, Map, Value};
    use std::collections::HashMap;
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};

    struct Client {
        sock: Stream,
        session_id: Option<String>,
        browser: bool,
    }

    #[derive(Default)]
    struct State {
        next_id: u64,
        relayed: HashMap<u64, (u64, Value)>,
        own: HashMap<u64, Sender<Value>>,
        by_session: HashMap<String, u64>,
        clients: HashMap<u64, Client>,
        socks: HashMap<u64, Stream>,
        guarded: HashMap<String, String>,
        client_attaching: HashMap<String, u32>,
        pipe_gone: Option<String>,
    }

    struct Broker {
        st: Mutex<State>,
        to_chrome: Mutex<Option<File>>,
        log: String,
        dir: String,
        allowlist: Option<(String, Option<String>)>,
    }

    fn line(sock: &Stream, msg: &Value) {
        let mut s = sock;
        let _ = s.write_all(format!("{msg}\n").as_bytes());
    }

    fn append(path: &str, text: &str) {
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(text.as_bytes());
        }
    }

    impl Broker {
        fn id(&self) -> u64 {
            let mut st = self.st.lock().unwrap();
            st.next_id += 1;
            st.next_id
        }

        /// Write one message to Chrome; false once the pipe is gone.
        fn to_pipe(&self, msg: &Value) -> bool {
            if self.st.lock().unwrap().pipe_gone.is_some() {
                return false;
            }
            let mut w = self.to_chrome.lock().unwrap();
            let Some(f) = w.as_mut() else { return false };
            let mut bytes = msg.to_string().into_bytes();
            bytes.push(0);
            if let Err(e) = f.write_all(&bytes) {
                drop(w);
                self.lose_pipe(&format!("writing to it failed: {e}"));
                return false;
            }
            true
        }

        fn lose_pipe(&self, why: &str) {
            let mut st = self.st.lock().unwrap();
            if st.pipe_gone.is_some() {
                return;
            }
            st.pipe_gone = Some(why.into());
            append(&self.log, &format!("browser-automation broker: Chrome's DevTools pipe is gone ({why}); waiting for Chrome to exit\n"));
            let relayed: Vec<_> = st.relayed.drain().collect();
            for (_, (cid, orig)) in relayed {
                if let Some(c) = st.clients.get(&cid) {
                    line(&c.sock, &json!({"id": orig, "error": {"code": -32000, "message": format!("Chrome is shutting down: {why}")}}));
                }
            }
            for (_, tx) in st.own.drain() {
                let _ = tx.send(json!({"error": {"message": why}}));
            }
            for s in st.socks.values() {
                sys::hang_up(s);
            }
        }

        /// A command of the broker's own; waits for Chrome's answer.
        fn ask(&self, method: &str, params: Value) -> Value {
            let (tx, rx) = channel();
            let id = {
                let mut st = self.st.lock().unwrap();
                if let Some(g) = &st.pipe_gone {
                    return json!({"error": {"message": format!("Chrome is shutting down: {g}")}});
                }
                st.next_id += 1;
                let id = st.next_id;
                st.own.insert(id, tx);
                id
            };
            if !self.to_pipe(&json!({"id": id, "method": method, "params": params})) {
                self.st.lock().unwrap().own.remove(&id);
                return json!({"error": {"message": "Chrome is shutting down: its DevTools pipe is closed"}});
            }
            rx.recv().unwrap_or_else(|_| json!({"error": {"message": "Chrome is shutting down"}}))
        }

        fn on_chrome_message(&self, msg: Value) {
            if let Some(id) = msg.get("id").and_then(|i| i.as_u64()) {
                let mut st = self.st.lock().unwrap();
                if let Some(tx) = st.own.remove(&id) {
                    let _ = tx.send(msg);
                    return;
                }
                let Some((cid, orig)) = st.relayed.remove(&id) else { return };
                let mut m = msg.as_object().cloned().unwrap_or_default();
                m.remove("sessionId");
                m.insert("id".into(), orig);
                if let Some(c) = st.clients.get(&cid) {
                    line(&c.sock, &Value::Object(m));
                }
                return;
            }
            let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            if let Some(sid) = msg.get("sessionId").and_then(|s| s.as_str()) {
                let st = self.st.lock().unwrap();
                if st.guarded.contains_key(sid) {
                    drop(st);
                    if method == "Fetch.requestPaused" {
                        self.on_paused(sid, &params);
                    }
                    return;
                }
                if let Some(c) = st.by_session.get(sid).and_then(|cid| st.clients.get(cid)) {
                    line(&c.sock, &json!({"method": method, "params": params}));
                }
                return;
            }
            if self.allowlist.is_some() && method == "Target.attachedToTarget" {
                let t = params.get("targetInfo").and_then(|t| t.get("targetId")).and_then(|t| t.as_str()).unwrap_or("").to_string();
                let mut st = self.st.lock().unwrap();
                let pending = st.client_attaching.get(&t).copied().unwrap_or(0);
                if pending > 0 {
                    if pending == 1 {
                        st.client_attaching.remove(&t);
                    } else {
                        st.client_attaching.insert(t, pending - 1);
                    }
                } else {
                    drop(st);
                    self.on_attached(&params);
                    return;
                }
            }
            let mut st = self.st.lock().unwrap();
            let detached_sid = params.get("sessionId").and_then(|s| s.as_str()).unwrap_or("").to_string();
            if method == "Target.detachedFromTarget" && st.guarded.remove(&detached_sid).is_some() {
                return;
            }
            if method == "Target.detachedFromTarget" {
                if let Some(cid) = st.by_session.remove(&detached_sid) {
                    if let Some(c) = st.clients.get_mut(&cid) {
                        c.session_id = None;
                        sys::hang_up(&c.sock);
                    }
                }
            }
            let ev = json!({"method": method, "params": params});
            for c in st.clients.values() {
                if c.browser {
                    line(&c.sock, &ev);
                }
            }
        }

        fn on_attached(&self, p: &Value) {
            let Some(sid) = p.get("sessionId").and_then(|s| s.as_str()) else { return };
            let Some(info) = p.get("targetInfo") else { return };
            if info.get("type").and_then(|t| t.as_str()) == Some("page") {
                let tid = info.get("targetId").and_then(|t| t.as_str()).unwrap_or("").to_string();
                self.st.lock().unwrap().guarded.insert(sid.into(), tid);
                let pat = json!({"patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Request"}]});
                self.to_pipe(&json!({"id": self.id(), "method": "Fetch.enable", "params": pat, "sessionId": sid}));
                self.to_pipe(&json!({"id": self.id(), "method": "Runtime.runIfWaitingForDebugger", "params": {}, "sessionId": sid}));
                return;
            }
            self.to_pipe(&json!({"id": self.id(), "method": "Runtime.runIfWaitingForDebugger", "params": {}, "sessionId": sid}));
            self.to_pipe(&json!({"id": self.id(), "method": "Target.detachFromTarget", "params": {"sessionId": sid}}));
        }

        fn on_paused(&self, sid: &str, p: &Value) {
            let Some(request_id) = p.get("requestId").and_then(|r| r.as_str()) else { return };
            let target_id = self.st.lock().unwrap().guarded.get(sid).cloned();
            let url = p.get("request").and_then(|r| r.get("url")).and_then(|u| u.as_str()).unwrap_or("").to_string();
            let top = p.get("frameId").and_then(|f| f.as_str()) == target_id.as_deref();
            let (mut allowed, mut why) = (!top, "a frame inside a page".to_string());
            if top {
                let (dir, ctx) = self.allowlist.clone().unwrap();
                let d = decide(&url, &load_allowlist(&dir, ctx.as_deref()));
                allowed = d.allowed;
                why = d.why;
            }
            if allowed {
                self.to_pipe(&json!({"id": self.id(), "method": "Fetch.continueRequest", "params": {"requestId": request_id}, "sessionId": sid}));
                return;
            }
            self.to_pipe(&json!({"id": self.id(), "method": "Fetch.failRequest", "params": {"requestId": request_id, "errorReason": "BlockedByClient"}, "sessionId": sid}));
            append(&Path::new(&self.dir).join("allowlist.log").to_string_lossy(), &format!("{} blocked {url}: {why}\n", iso_now()));
        }

        fn serve_client(self: Arc<Self>, cid: u64, sock: Stream) {
            let reader = match sys::clone(&sock) {
                Ok(r) => r,
                Err(_) => return,
            };
            let mut br = BufReader::new(reader);
            let mut attached = false;
            loop {
                let mut buf = String::new();
                match br.read_line(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(msg) = serde_json::from_str::<Value>(buf.trim_end_matches('\n')) else {
                    sys::hang_up(&sock);
                    break;
                };
                if !attached {
                    attached = true;
                    let Ok(own) = sys::clone(&sock) else { break };
                    let mut client = Client { sock: own, session_id: None, browser: false };
                    match (msg.get("attach").and_then(|a| a.as_str()), msg.get("targetId").and_then(|t| t.as_str())) {
                        (Some("browser"), _) => client.browser = true,
                        (Some("target"), Some(tid)) => {
                            if self.allowlist.is_some() {
                                *self.st.lock().unwrap().client_attaching.entry(tid.into()).or_insert(0) += 1;
                            }
                            let r = self.ask("Target.attachToTarget", json!({"targetId": tid, "flatten": true}));
                            let err = r.get("error").cloned();
                            if self.allowlist.is_some() && err.is_some() {
                                let mut st = self.st.lock().unwrap();
                                let left = st.client_attaching.get(tid).copied().unwrap_or(1).saturating_sub(1);
                                if left > 0 {
                                    st.client_attaching.insert(tid.into(), left);
                                } else {
                                    st.client_attaching.remove(tid);
                                }
                            }
                            // The connection may have closed while the attach was in flight.
                            if sys::peer_gone(&sock) {
                                if err.is_none() {
                                    if let Some(s) = r.get("result").and_then(|x| x.get("sessionId")) {
                                        self.to_pipe(&json!({"id": self.id(), "method": "Target.detachFromTarget", "params": {"sessionId": s}}));
                                    }
                                }
                                break;
                            }
                            if let Some(e) = err {
                                let m = e.get("message").and_then(|m| m.as_str()).unwrap_or("");
                                line(&sock, &json!({"error": format!("target {tid}: {m}")}));
                                sys::hang_up(&sock);
                                break;
                            }
                            let sid = r.get("result").and_then(|x| x.get("sessionId")).and_then(|s| s.as_str()).unwrap_or("").to_string();
                            self.st.lock().unwrap().by_session.insert(sid.clone(), cid);
                            client.session_id = Some(sid);
                        }
                        _ => {
                            line(&sock, &json!({"error": "first line must be {\"attach\":\"browser\"} or {\"attach\":\"target\",\"targetId\":…}"}));
                            sys::hang_up(&sock);
                            break;
                        }
                    }
                    self.st.lock().unwrap().clients.insert(cid, client);
                    line(&sock, &json!({"attached": true}));
                    continue;
                }
                let (Some(orig), Some(method)) = (msg.get("id").filter(|i| i.is_number()), msg.get("method").and_then(|m| m.as_str())) else {
                    continue;
                };
                let (id, sid) = {
                    let mut st = self.st.lock().unwrap();
                    st.next_id += 1;
                    let id = st.next_id;
                    st.relayed.insert(id, (cid, orig.clone()));
                    (id, st.clients.get(&cid).and_then(|c| c.session_id.clone()))
                };
                let mut out = Map::new();
                out.insert("id".into(), json!(id));
                out.insert("method".into(), json!(method));
                out.insert("params".into(), msg.get("params").cloned().unwrap_or(json!({})));
                if let Some(s) = sid {
                    out.insert("sessionId".into(), json!(s));
                }
                if !self.to_pipe(&Value::Object(out)) {
                    let gone = {
                        let mut st = self.st.lock().unwrap();
                        st.relayed.remove(&id);
                        st.pipe_gone.clone().unwrap_or_else(|| "its DevTools pipe is closed".into())
                    };
                    line(&sock, &json!({"id": orig, "error": {"code": -32000, "message": format!("Chrome is shutting down: {gone}")}}));
                    sys::hang_up(&sock);
                    break;
                }
            }
            // gone(): forget the connection and detach its session.
            let detach = {
                let mut st = self.st.lock().unwrap();
                st.socks.remove(&cid);
                let Some(c) = st.clients.remove(&cid) else { return };
                st.relayed.retain(|_, (c2, _)| *c2 != cid);
                if let Some(s) = &c.session_id {
                    st.by_session.remove(s);
                }
                c.session_id
            };
            if let Some(s) = detach {
                self.to_pipe(&json!({"id": self.id(), "method": "Target.detachFromTarget", "params": {"sessionId": s}}));
            }
        }
    }

    fn socket_answers(path: &str) -> bool {
        sys::answers(path)
    }

    fn served_socket(dir: &str) -> Option<String> {
        let t = fs::read_to_string(Path::new(dir).join("broker.json")).ok()?;
        serde_json::from_str::<Value>(&t).ok()?.get("socket")?.as_str().map(String::from)
    }

    /// The O_EXCL-by-link lock that makes exactly one broker per directory.
    fn take_lock(lock: &str) -> R<bool> {
        let mine = format!("{lock}.{}", pid());
        fs::write(&mine, format!("{}\n", pid())).map_err(|e| e.to_string())?;
        sys::private(&mine, 0o600);
        let mut got = false;
        for _ in 0..2 {
            match fs::hard_link(&mine, lock) {
                Ok(()) => {
                    got = true;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let holder = fs::read_to_string(lock).ok().and_then(|t| t.trim().parse::<i64>().ok());
                    if let Some(p) = holder {
                        if p > 0 && alive(p) {
                            break;
                        }
                    }
                    let _ = fs::remove_file(lock);
                }
                Err(e) => {
                    let _ = fs::remove_file(&mine);
                    return Err(e.to_string());
                }
            }
        }
        let _ = fs::remove_file(&mine);
        Ok(got)
    }

    pub fn run_broker(o: BrokerOptions) -> R<()> {
        sys::prepare(&o);
        let lock = Path::new(&o.dir).join("broker.lock").to_string_lossy().into_owned();
        if !take_lock(&lock)? {
            for _ in 0..240 {
                let theirs = served_socket(&o.dir).unwrap_or_else(|| o.socket.clone());
                if socket_answers(&theirs) || socket_answers(&o.socket) {
                    return Ok(());
                }
                sleep_ms(250);
            }
            return Err(format!("another broker holds {lock}, but nothing answered on {} within 60s", o.socket));
        }
        let release = || {
            if fs::read_to_string(&lock).map(|t| t.trim() == pid().to_string()).unwrap_or(false) {
                let _ = fs::remove_file(&lock);
            }
        };
        let r = serve(&o);
        release();
        r
    }

    fn serve(o: &BrokerOptions) -> R<()> {
        sys::clear_stale(&o.socket)?;
        let log = fs::OpenOptions::new().create(true).append(true).open(&o.log).map_err(|e| e.to_string())?;
        sys::private(&o.log, 0o600);

        // fd 3: Chrome reads our commands; fd 4: Chrome writes its answers.
        let (mut chrome, to_chrome, mut from_chrome) = match sys::spawn_chrome(&o.chrome, &super::chrome_args(&o.profile), &log) {
            Ok(x) => x,
            Err(e) => {
                append(&o.log, &format!("browser-automation broker: could not start {}: {e}\n", o.chrome));
                return Ok(());
            }
        };
        drop(log);
        let chrome_pid = chrome.pid();

        let b = Arc::new(Broker {
            st: Mutex::new(State::default()),
            to_chrome: Mutex::new(Some(to_chrome)),
            log: o.log.clone(),
            dir: o.dir.clone(),
            allowlist: o.allowlist.clone(),
        });

        // Chrome -> us.
        {
            let b = b.clone();
            std::thread::spawn(move || {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 65536];
                loop {
                    match from_chrome.read(&mut chunk) {
                        Ok(0) => {
                            b.lose_pipe("it closed");
                            return;
                        }
                        Err(e) => {
                            b.lose_pipe(&format!("reading from it failed: {e}"));
                            return;
                        }
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                    while let Some(end) = buf.iter().position(|&c| c == 0) {
                        let raw: Vec<u8> = buf.drain(..=end).collect();
                        if let Ok(msg) = serde_json::from_slice::<Value>(&raw[..raw.len() - 1]) {
                            b.on_chrome_message(msg);
                        }
                    }
                }
            });
        }

        // The allowlist guard: auto-attach to every tab before it runs.
        if let Some((dir, ctx)) = &o.allowlist {
            let r = b.ask("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}));
            if let Some(e) = r.get("error") {
                kill(chrome_pid, SIGKILL);
                return Err(format!("could not turn on the allowlist guard: {}", e.get("message").and_then(|m| m.as_str()).unwrap_or("")));
            }
            let list = load_allowlist(dir, ctx.as_deref());
            let t = b.ask("Target.getTargets", json!({}));
            let infos = t.get("result").and_then(|r| r.get("targetInfos")).and_then(|x| x.as_array()).cloned().unwrap_or_default();
            for info in infos {
                let url = info.get("url").and_then(|u| u.as_str()).unwrap_or("about:blank");
                if info.get("type").and_then(|x| x.as_str()) != Some("page") || decide(url, &list).allowed {
                    continue;
                }
                b.to_pipe(&json!({"id": b.id(), "method": "Target.closeTarget", "params": {"targetId": info.get("targetId")}}));
                append(
                    &Path::new(&o.dir).join("allowlist.log").to_string_lossy(),
                    &format!("{} closed {url}, open before the guard was on: {}\n", iso_now(), decide(url, &list).why),
                );
            }
        }

        let mut listener = match sys::listen(&o.socket) {
            Ok(l) => l,
            Err(e) => {
                kill(chrome_pid, SIGKILL);
                return Err(format!("could not listen on {}: {e}", o.socket));
            }
        };
        let mut state = Map::new();
        state.insert("brokerPid".into(), json!(pid()));
        state.insert("chromePid".into(), json!(chrome_pid));
        state.insert("profile".into(), json!(o.profile));
        state.insert("socket".into(), json!(o.socket));
        state.insert("startedAt".into(), json!(iso_now()));
        if let Some((dir, ctx)) = &o.allowlist {
            state.insert("allowlist".into(), json!(Path::new(dir).join(format!("{}.json", ctx.as_deref().unwrap_or("default")))));
        }
        let state_path = Path::new(&o.dir).join("broker.json");
        fs::write(&state_path, serde_json::to_string_pretty(&Value::Object(state)).unwrap() + "\n").map_err(|e| e.to_string())?;
        sys::private(&state_path.to_string_lossy(), 0o600);

        {
            let b = b.clone();
            std::thread::spawn(move || {
                let mut next = 0u64;
                loop {
                    let Ok(sock) = listener.accept() else {
                        sleep_ms(50);
                        continue;
                    };
                    next += 1;
                    let cid = next;
                    if let Ok(c) = sys::clone(&sock) {
                        b.st.lock().unwrap().socks.insert(cid, c);
                    }
                    let b = b.clone();
                    std::thread::spawn(move || b.serve_client(cid, sock));
                }
            });
        }

        // Asked to stop: Browser.close, then close the pipe after 10s, SIGKILL after 20s.
        sys::on_stop_signals();
        {
            let b = b.clone();
            std::thread::spawn(move || loop {
                if STOP.load(Ordering::SeqCst) {
                    b.to_pipe(&json!({"id": b.id(), "method": "Browser.close", "params": {}}));
                    sleep_ms(10_000);
                    b.to_chrome.lock().unwrap().take();
                    b.lose_pipe("closed by the broker: Chrome did not quit within 10s of Browser.close");
                    sleep_ms(10_000);
                    kill(chrome_pid, SIGKILL);
                    return;
                }
                sleep_ms(100);
            });
        }

        chrome.wait();
        // cleanup: hang up on everyone, remove the socket and state.
        for s in b.st.lock().unwrap().socks.values() {
            sys::hang_up(s);
        }
        sys::remove_socket(&o.socket);
        let _ = fs::remove_file(&state_path);
        Ok(())
    }
}
