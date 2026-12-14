// The pipe broker (core/broker.ts): owns Chrome's DevTools pipe (fds 3/4,
// NUL-delimited JSON) and serves it to this OS user only, on a Unix socket in a
// 0700 directory. Same wire protocol as the TS broker, so either CLI can talk
// to either broker:
//
//   client -> broker   {"attach":"browser"} | {"attach":"target","targetId":…}\n
//   broker -> client   {"attached":true}\n   (or {"error":"…"}\n and hang up)
//   then CDP JSON, one message per line, ids rewritten so connections never collide.
//
// Threads instead of an event loop: one reads Chrome's pipe, one accepts, one
// per connection, and the main thread waits for Chrome to exit.

use crate::util::{R};

#[cfg_attr(not(unix), allow(dead_code))]
pub struct BrokerOptions {
    pub chrome: String,
    pub profile: String,
    pub dir: String,
    pub socket: String,
    pub log: String,
    pub allowlist: Option<(String, Option<String>)>,
}

#[cfg_attr(not(unix), allow(dead_code))]
pub const NO_AUTOMATION_MARK: &str = "--disable-blink-features=AutomationControlled";

#[cfg_attr(not(unix), allow(dead_code))]
pub fn chrome_args(profile: &str) -> Vec<String> {
    vec![
        "--remote-debugging-pipe".into(),
        NO_AUTOMATION_MARK.into(),
        format!("--user-data-dir={profile}"),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "about:blank".into(),
    ]
}

#[cfg(not(unix))]
pub fn run_broker(_o: BrokerOptions) -> R<()> {
    // Windows needs a named-pipe server (CreateNamedPipeW) and Chrome's pipe
    // handles passed through STARTUPINFO's CRT fd table; not ported in this trial.
    Err("broker: not ported yet on this platform (Windows named-pipe server)".into())
}

#[cfg(unix)]
pub use unix::run_broker;

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::allowlist::{decide, load_allowlist};
    use crate::util::{alive, iso_now, kill, pid, sleep_ms, SIGKILL};
    use serde_json::{json, Map, Value};
    use std::collections::HashMap;
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};

    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }

    struct Client {
        sock: UnixStream,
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
        socks: HashMap<u64, UnixStream>,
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

    fn line(sock: &UnixStream, msg: &Value) {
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
                let _ = s.shutdown(std::net::Shutdown::Both);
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
                        let _ = c.sock.shutdown(std::net::Shutdown::Both);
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

        fn serve_client(self: Arc<Self>, cid: u64, sock: UnixStream) {
            let reader = match sock.try_clone() {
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
                    let _ = sock.shutdown(std::net::Shutdown::Both);
                    break;
                };
                if !attached {
                    attached = true;
                    let mut client = Client { sock: sock.try_clone().unwrap(), session_id: None, browser: false };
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
                            if peer_gone(&sock) {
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
                                let _ = sock.shutdown(std::net::Shutdown::Both);
                                break;
                            }
                            let sid = r.get("result").and_then(|x| x.get("sessionId")).and_then(|s| s.as_str()).unwrap_or("").to_string();
                            self.st.lock().unwrap().by_session.insert(sid.clone(), cid);
                            client.session_id = Some(sid);
                        }
                        _ => {
                            line(&sock, &json!({"error": "first line must be {\"attach\":\"browser\"} or {\"attach\":\"target\",\"targetId\":…}"}));
                            let _ = sock.shutdown(std::net::Shutdown::Both);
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
                    let _ = sock.shutdown(std::net::Shutdown::Both);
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

    fn peer_gone(sock: &UnixStream) -> bool {
        use std::os::fd::AsRawFd;
        let mut b = [0u8; 1];
        let n = unsafe { libc::recv(sock.as_raw_fd(), b.as_mut_ptr() as *mut libc::c_void, 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        n == 0
    }

    fn socket_answers(path: &str) -> bool {
        UnixStream::connect(path).is_ok()
    }

    fn served_socket(dir: &str) -> Option<String> {
        let t = fs::read_to_string(Path::new(dir).join("broker.json")).ok()?;
        serde_json::from_str::<Value>(&t).ok()?.get("socket")?.as_str().map(String::from)
    }

    /// The O_EXCL-by-link lock that makes exactly one broker per directory.
    fn take_lock(lock: &str) -> R<bool> {
        let mine = format!("{lock}.{}", pid());
        fs::write(&mine, format!("{}\n", pid())).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&mine, fs::Permissions::from_mode(0o600));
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

    pub fn run_broker(o: BrokerOptions) -> R<()> {
        unsafe {
            libc::umask(0o077);
        }
        let sock_dir = Path::new(&o.socket).parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for d in [Path::new(&o.dir).to_path_buf(), sock_dir] {
            let _ = fs::create_dir_all(&d);
            let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
        }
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
        if Path::new(&o.socket).exists() {
            if socket_answers(&o.socket) {
                return Err(format!("a broker is already serving {}", o.socket));
            }
            let _ = fs::remove_file(&o.socket);
        }
        let log = fs::OpenOptions::new().create(true).append(true).open(&o.log).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&o.log, fs::Permissions::from_mode(0o600));

        // fd 3: Chrome reads our commands; fd 4: Chrome writes its answers.
        let (c_read, p_write) = pipe_pair();
        let (p_read, c_write) = pipe_pair();
        cloexec(p_write);
        cloexec(p_read);
        let mut cmd = std::process::Command::new(&o.chrome);
        cmd.args(super::chrome_args(&o.profile))
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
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
        let mut chrome = match spawned {
            Ok(c) => c,
            Err(e) => {
                append(&o.log, &format!("browser-automation broker: could not start {}: {e}\n", o.chrome));
                return Ok(());
            }
        };
        let chrome_pid = chrome.id() as i64;
        let to_chrome = unsafe { File::from_raw_fd(p_write) };
        let mut from_chrome = unsafe { File::from_raw_fd(p_read) };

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
                let _ = chrome.kill();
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

        let listener = UnixListener::bind(&o.socket).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&o.socket, fs::Permissions::from_mode(0o600));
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
        let _ = fs::set_permissions(&state_path, fs::Permissions::from_mode(0o600));

        {
            let b = b.clone();
            std::thread::spawn(move || {
                let mut next = 0u64;
                for conn in listener.incoming() {
                    let Ok(sock) = conn else { continue };
                    next += 1;
                    let cid = next;
                    if let Ok(c) = sock.try_clone() {
                        b.st.lock().unwrap().socks.insert(cid, c);
                    }
                    let b = b.clone();
                    std::thread::spawn(move || b.serve_client(cid, sock));
                }
            });
        }

        // Asked to stop: Browser.close, then close the pipe after 10s, SIGKILL after 20s.
        unsafe {
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        }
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

        let _ = chrome.wait();
        // cleanup: hang up on everyone, remove the socket and state.
        for s in b.st.lock().unwrap().socks.values() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        let _ = fs::remove_file(&o.socket);
        let _ = fs::remove_file(&state_path);
        Ok(())
    }
}
