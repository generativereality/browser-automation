// Starting and stopping this user's Chrome: which binary (core/chrome-path.ts),
// which profile (core/profile.ts), and the pipe broker's lifecycle
// (core/launch-pipe.ts).

use crate::cdp::{browser_version, close_browser};
use crate::out;
use crate::store::{active_context, active_context_name, broker_dir, broker_state, broker_state_path, cdp_port, socket_path};
use crate::util::{alive, env, home_dir, list_processes, process_with, Listing, LISTING_HANGS, kill, now_ms, parse_iso_ms, ps, sleep_ms, uid, SIGKILL, SIGTERM};
use std::fs;
use std::path::{Path, PathBuf};

// ── Chrome binary ──────────────────────────────────────────────────────────

pub struct ChromeChoice {
    pub path: Option<String>,
    pub source: String,
    pub ignored: Option<String>,
    pub edge_found: Option<String>,
}

pub fn edge_allowed() -> bool {
    env("BROWSER_AUTOMATION_EDGE").map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on")).unwrap_or(false)
}

fn executable(p: &str) -> bool {
    let Ok(m) = fs::metadata(p) else { return false };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(std::ffi::OsStr::new(p).as_bytes()).unwrap_or_default();
        unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    true
}

fn platform_candidates() -> Vec<(String, String)> {
    let j = |a: &Path, b: &str| ps(&a.join(b));
    if cfg!(target_os = "macos") {
        let system = PathBuf::from(env("BROWSER_AUTOMATION_TEST_SYSTEM_APPS").unwrap_or_else(|| "/Applications".into()));
        let user = home_dir().join("Applications");
        let mac = "Google Chrome.app/Contents/MacOS/Google Chrome";
        let edge = "Microsoft Edge.app/Contents/MacOS/Microsoft Edge";
        return vec![
            (j(&system, mac), "/Applications".into()),
            (j(&user, mac), "~/Applications".into()),
            (j(&system, edge), "/Applications (Edge)".into()),
            (j(&user, edge), "~/Applications (Edge)".into()),
        ];
    }
    if cfg!(windows) {
        let mut out = vec![];
        let exe = r"Google\Chrome\Application\chrome.exe";
        let edge = r"Microsoft\Edge\Application\msedge.exe";
        if let Some(p) = env("PROGRAMFILES") {
            out.push((j(Path::new(&p), exe), "Program Files".into()));
        }
        if let Some(p) = env("PROGRAMFILES(X86)") {
            out.push((j(Path::new(&p), exe), "Program Files (x86)".into()));
        }
        if let Some(p) = env("LOCALAPPDATA") {
            out.push((j(Path::new(&p), exe), "%LOCALAPPDATA%".into()));
        }
        if let Some(p) = env("PROGRAMFILES(X86)") {
            out.push((j(Path::new(&p), edge), "Program Files (x86) (Edge)".into()));
        }
        if let Some(p) = env("PROGRAMFILES") {
            out.push((j(Path::new(&p), edge), "Program Files (Edge)".into()));
        }
        return out;
    }
    let path = env("PATH").unwrap_or_default();
    let mut out = vec![];
    for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "microsoft-edge-stable"] {
        for d in path.split(':').filter(|d| !d.is_empty()) {
            out.push((j(Path::new(d), name), format!("PATH ({name})")));
        }
    }
    out
}

fn is_edge(source: &str) -> bool {
    source.contains("Edge") || source.contains("microsoft-edge")
}

pub fn chrome_executable() -> ChromeChoice {
    let mut ignored = None;
    for name in ["BROWSER_AUTOMATION_CHROME", "CHROME"] {
        let Some(v) = env(name) else { continue };
        if executable(&v) {
            return ChromeChoice { path: Some(v), source: name.into(), ignored: None, edge_found: None };
        }
        ignored.get_or_insert(format!("{name}={v} is not an executable file"));
    }
    let found: Vec<_> = platform_candidates().into_iter().filter(|c| executable(&c.0)).collect();
    if let Some(hit) = found.iter().find(|c| edge_allowed() || !is_edge(&c.1)) {
        return ChromeChoice { path: Some(hit.0.clone()), source: hit.1.clone(), ignored, edge_found: None };
    }
    ChromeChoice { path: None, source: "not found".into(), ignored, edge_found: found.iter().find(|c| is_edge(&c.1)).map(|c| c.0.clone()) }
}

pub fn chrome_search_description() -> String {
    let edge = edge_allowed();
    if cfg!(target_os = "macos") {
        return format!("Google Chrome{} in /Applications and ~/Applications", if edge { ", then Microsoft Edge," } else { "" });
    }
    if cfg!(windows) {
        return format!(
            "Chrome in Program Files, Program Files (x86) and %LOCALAPPDATA%{}",
            if edge { ", then Edge in Program Files (x86) and Program Files" } else { "" }
        );
    }
    format!(
        "google-chrome, google-chrome-stable, chromium{} on PATH",
        if edge { ", chromium-browser, microsoft-edge and microsoft-edge-stable" } else { " and chromium-browser" }
    )
}

pub fn edge_hint(c: &ChromeChoice) -> String {
    match &c.edge_found {
        Some(p) => format!(" Microsoft Edge is installed ({p}): set BROWSER_AUTOMATION_EDGE=1 to use it. It is opt-in because Edge on a managed Windows laptop may sign itself in to the Windows account."),
        None => String::new(),
    }
}

// ── Profile ────────────────────────────────────────────────────────────────

pub fn home_profile_dir() -> String {
    ps(&home_dir().join(".browser-automation").join("chrome-profile"))
}

pub fn legacy_profile_dir() -> String {
    ps(&home_dir().join("Library").join("Application Support").join("Google").join("Chrome").join("browser-automation"))
}

#[derive(PartialEq)]
enum Presence {
    Present,
    Absent,
    Unreadable,
}

fn presence(p: &str) -> Presence {
    match fs::symlink_metadata(p) {
        Ok(_) => Presence::Present,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Presence::Absent,
        Err(e) if e.raw_os_error() == Some(20) => Presence::Absent, // ENOTDIR
        Err(_) => Presence::Unreadable,
    }
}

/// (dir, source) — which profile to use, without changing anything on disk.
pub fn resolve_profile() -> (String, &'static str) {
    if let Some(ctx) = active_context() {
        return (ctx.profile_dir, "context");
    }
    if let Some(e) = env("BROWSER_AUTOMATION_PROFILE") {
        return (e, "env");
    }
    let home = home_profile_dir();
    if presence(&home) == Presence::Present {
        return (home, "home");
    }
    if presence(&legacy_profile_dir()) != Presence::Absent {
        return (legacy_profile_dir(), "legacy");
    }
    (home, "home")
}

pub struct Migration {
    pub outcome: &'static str,
    pub dir: String,
    pub detail: Option<String>,
}

/// None = cannot tell.
pub fn profile_in_use(dir: &str) -> Option<bool> {
    process_with(&format!("--user-data-dir={dir}"))
}

pub fn migrate_profile() -> Migration {
    let (dir, source) = resolve_profile();
    if source == "env" || source == "context" {
        return Migration { outcome: "explicit", dir, detail: None };
    }
    if source == "home" {
        let o = if presence(&dir) == Presence::Present { "current" } else { "fresh" };
        return Migration { outcome: o, dir, detail: None };
    }
    let legacy = legacy_profile_dir();
    let home = home_profile_dir();
    if presence(&legacy) == Presence::Unreadable {
        return Migration {
            outcome: "refused",
            dir: legacy.clone(),
            detail: Some(format!("this process may not read {legacy}. On macOS that is the app-data permission (\"… would like to access data from other apps\") for the app this is running under. Run `browser-automation profile --migrate` once from a terminal that can reach it, and every host will use the new location from then on.")),
        };
    }
    let in_use = profile_in_use(&legacy);
    if in_use.is_none() {
        return Migration {
            outcome: "in-use",
            dir: legacy.clone(),
            detail: Some(format!("{LISTING_HANGS}, so a Chrome may have {legacy} open, and it was not moved.")),
        };
    }
    if in_use == Some(true) {
        return Migration {
            outcome: "in-use",
            dir: legacy.clone(),
            detail: Some(format!("a running Chrome has {legacy} open, and a profile is never moved underneath one. It moves on the next launch after that Chrome quits — or now, with `browser-automation launch --restart`.")),
        };
    }
    if let Some(parent) = Path::new(&home).parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::rename(&legacy, &home) {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            let code = if e.raw_os_error() == Some(1) { "EPERM" } else { "EACCES" };
            return Migration {
                outcome: "refused",
                dir: legacy.clone(),
                detail: Some(format!("could not move {legacy} ({code}): this process may not write Chrome's folder. On macOS that is the app-data grant for the app this is running under. Nothing was changed; the old profile keeps working. Run `browser-automation profile --migrate` once from a terminal that can reach it.")),
            };
        }
        return Migration {
            outcome: "failed",
            dir: legacy.clone(),
            detail: Some(format!("could not move {legacy} to {home} ({e}). Nothing was changed; the old profile keeps working.")),
        };
    }
    for f in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
        let _ = fs::remove_file(Path::new(&home).join(f));
    }
    Migration { outcome: "moved", dir: home.clone(), detail: Some(format!("moved {legacy} → {home}")) }
}

// ── The pipe broker's lifecycle ────────────────────────────────────────────

pub fn broker_log_path() -> String {
    ps(&broker_dir().join("broker.log"))
}

/// Does something answer on this socket? Connect-and-close; no CDP.
pub fn socket_answers(socket: &str, _timeout_ms: u64) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }
    #[cfg(windows)]
    {
        crate::win::PipeStream::connect(socket).is_ok()
    }
}

/// A browser answers on the socket: the broker is there AND Chrome replies.
pub fn pipe_up(timeout_ms: u64) -> bool {
    socket_answers(&socket_path(), timeout_ms) && browser_version(timeout_ms).is_ok()
}

pub enum PipeHealth {
    Up(String),
    Down,
    /// starting (true) or hung (false)
    Unanswered { starting: bool, broker_pid: Option<i64>, chrome_pid: Option<i64>, started_at: Option<String>, waited: u64 },
}

pub const COLD_START_MS: u64 = 60_000;

pub fn pipe_health(tries: &[u64]) -> PipeHealth {
    if !socket_answers(&socket_path(), 3000) {
        return PipeHealth::Down;
    }
    for &t in tries {
        if let Ok(p) = browser_version(t) {
            return PipeHealth::Up(p);
        }
    }
    let st = broker_state();
    let g = |k: &str| st.as_ref().and_then(|s| s.get(k)).cloned();
    let started_at = g("startedAt").and_then(|v| v.as_str().map(String::from));
    let young = started_at.as_deref().and_then(parse_iso_ms).map(|s| now_ms().saturating_sub(s) < COLD_START_MS).unwrap_or(false);
    PipeHealth::Unanswered {
        starting: young,
        broker_pid: g("brokerPid").and_then(|v| v.as_i64()),
        chrome_pid: g("chromePid").and_then(|v| v.as_i64()),
        started_at,
        waited: ((tries.iter().sum::<u64>() as f64) / 1000.0).round() as u64,
    }
}

pub fn describe_unanswered(h: &PipeHealth, hint: bool, force_hung: bool) -> String {
    let PipeHealth::Unanswered { starting, broker_pid, chrome_pid, started_at, waited } = h else { return String::new() };
    let q = |p: &Option<i64>| p.map(|x| x.to_string()).unwrap_or_else(|| "?".into());
    let pids = format!("broker pid {}, Chrome pid {}", q(broker_pid), q(chrome_pid));
    if *starting && !force_hung {
        return format!("Chrome is starting: the broker ({pids}) accepts on {}, and Chrome has not answered yet.", socket_path());
    }
    format!(
        "The broker is hung: it accepts on {}, but Chrome has not answered in {waited}s ({pids}, up since {}).{}",
        socket_path(),
        started_at.clone().unwrap_or_else(|| "?".into()),
        if hint { " `browser-automation launch` replaces it; its tabs close, and they cannot be reached as it is." } else { "" }
    )
}

/// A Chrome of this user's still on the open port, from before the pipe.
/// None = cannot tell.
pub fn port_chrome_running() -> Option<bool> {
    if cfg!(windows) {
        return Some(crate::winlaunch::our_chrome_process(cdp_port()).is_some());
    }
    process_with(&format!("--remote-debugging-port={}", cdp_port()))
}

pub fn port_chrome_profile() -> Option<String> {
    if cfg!(windows) {
        return crate::winlaunch::our_chrome_process(cdp_port()).and_then(|p| p.1);
    }
    let Listing::Ok(out) = list_processes("ps", &["-Ao", "uid=,command="]) else { return None };
    let me = uid().to_string();
    let flag = format!("--remote-debugging-port={}", cdp_port());
    for line in out.lines() {
        let Some((u, cmd)) = crate::renderer::token(line) else { continue };
        let cmd = cmd.trim_start();
        if u != me || !cmd.contains(&flag) || cmd.contains("--type=") {
            continue;
        }
        if let Some(i) = cmd.find("--user-data-dir=") {
            let rest = &cmd[i + "--user-data-dir=".len()..];
            let end = rest.find(" --").unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
    }
    None
}

pub fn quit_port_chrome() {
    let url = format!("http://127.0.0.1:{}/json/version", cdp_port());
    let Ok((_, body)) = crate::ws::http_get(&url, 2000) else { return };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else { return };
    let Some(ws) = v.get("webSocketDebuggerUrl").and_then(|x| x.as_str()) else { return };
    if let Ok(mut s) = crate::cdp::connect(ws, 3000) {
        let _ = s.send("Browser.close", serde_json::json!({}), 3000);
        s.close();
    }
}

/// Two profile paths are the same folder (on Windows: case and slash direction aside).
pub fn same_dir(a: &str, b: &str) -> bool {
    if !cfg!(windows) {
        return a == b;
    }
    let n = |p: &str| crate::util::resolve_path(&p.replace('/', "\\")).to_string_lossy().to_lowercase();
    n(a) == n(b)
}

// ── The launch script (scripts/launch-chrome.sh), carried inside the binary ──

/// The port path on macOS and Linux, and `--stop` of a Chrome from before the
/// pipe. bash needs a real file, so it is written out once per content under
/// ~/.browser-automation/bin-assets/ (as the bun-built binary does) and reused.
/// Not on Windows, which has its own path (winlaunch.rs) and no bash.
#[cfg(unix)]
pub const LAUNCH_SCRIPT: &str = include_str!("../../scripts/launch-chrome.sh");

#[cfg(unix)]
pub fn launch_script_path() -> Result<String, String> {
    materialize("launch-chrome.sh", LAUNCH_SCRIPT)
}

#[cfg(windows)]
pub fn launch_script_path() -> Result<String, String> {
    Err("the launch script is POSIX-only; Windows does not use it".into())
}

#[cfg(unix)]
fn materialize(name: &str, content: &str) -> Result<String, String> {
    let hash = &crate::store::sha256_hex(content.as_bytes())[..12];
    let dir = home_dir().join(".browser-automation").join("bin-assets");
    let file = dir.join(format!("{hash}-{name}"));
    if fs::read_to_string(&file).map(|t| t == content).unwrap_or(false) {
        return Ok(ps(&file));
    }
    let failed = |e: std::io::Error| format!("could not write {name} to {}: {e}", dir.display());
    fs::create_dir_all(&dir).map_err(failed)?;
    // Write then rename, so a parallel invocation never runs a half-written script.
    let tmp = dir.join(format!("{hash}-{name}.{}.tmp", crate::util::pid()));
    fs::write(&tmp, content).map_err(failed)?;
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700));
    fs::rename(&tmp, &file).map_err(failed)?;
    Ok(ps(&file))
}

/// Start the broker (this same binary, `broker …`) detached, and wait until Chrome answers through it.
pub fn start_broker(chrome: &str, profile: &str, chrome_log: &str) -> Result<u64, String> {
    if let Some(r) = crate::store::guarded_start_refusal(crate::allowlist::allowlist_dir().as_deref()) {
        return Err(r);
    }
    let start = now_ms();
    let _ = fs::create_dir_all(broker_dir());
    let log = fs::OpenOptions::new().create(true).append(true).open(broker_log_path()).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["broker", "--chrome", chrome, "--profile", profile, "--log", chrome_log]);
    if let Some(ctx) = active_context_name() {
        cmd.args(["--context", &ctx]);
    }
    cmd.env_remove("BAC_CONTEXT")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // detached: outlives this command
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut exited = None;
    // Poll often: Chrome usually answers well under a second after it starts, and every
    // poll interval is time `launch` waits for nothing.
    while now_ms() - start < 60_000 {
        if pipe_up(1000) {
            return Ok(((now_ms() - start) as f64 / 1000.0).round() as u64);
        }
        if let Ok(Some(st)) = child.try_wait() {
            exited = Some(st);
            // Exit 0 with the socket served: another `launch` came first and its broker has the
            // browser, so ours stepped aside. That Chrome may still be starting: wait for it.
            if !(st.success() && socket_answers(&socket_path(), 1000)) {
                break;
            }
        }
        sleep_ms(50);
    }
    match exited {
        // A clean exit means another `launch` won and its Chrome answers: ours came a moment too
        // early to see it. Two sessions starting Chrome at once is all it takes.
        Some(st) if st.success() && pipe_up(5000) => Ok(((now_ms() - start) as f64 / 1000.0).round() as u64),
        Some(st) => Err(format!(
            "the broker stopped (exit {}) before Chrome answered.{}{} Broker log: {}; Chrome's log: {chrome_log}",
            st.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into()),
            broker_said(),
            refused_devtools(chrome_log),
            broker_log_path()
        )),
        None => Err(format!(
            "Chrome did not answer on {} within 60s.{} Broker log: {}; Chrome's log: {chrome_log}",
            socket_path(),
            refused_devtools(chrome_log),
            broker_log_path()
        )),
    }
}

fn tail(path: &str, n: usize) -> String {
    let t = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&t[t.len().saturating_sub(n)..]).into_owned()
}

fn broker_said() -> String {
    let t = tail(&broker_log_path(), 4096);
    match t.trim().split('\n').filter(|l| !l.is_empty()).last() {
        Some(l) => format!(" It said: \"{}\".", l.trim()),
        None => String::new(),
    }
}

fn refused_devtools(chrome_log: &str) -> String {
    if !tail(chrome_log, 16384).contains("requires a non-default data directory") {
        return String::new();
    }
    format!(
        " Chrome refused DevTools: it took this profile for its default one (\"DevTools remote debugging requires a non-default data directory\"). It decides that from its own app-data folder, so this happens when it cannot find that folder: check that {} this account's own.",
        if cfg!(windows) { "USERPROFILE and LOCALAPPDATA are" } else { "HOME is" }
    )
}

/// Quit the pipe Chrome and wait for the broker to go.
pub fn stop_broker(hung: bool) -> Result<(), String> {
    let st = broker_state();
    let pid = |k: &str| st.as_ref().and_then(|s| s.get(k)).and_then(|v| v.as_i64()).unwrap_or(-1);
    let (bp, cp) = (pid("brokerPid"), pid("chromePid"));
    // On Windows a broker that was ended (there are no signals to catch) leaves
    // its state file behind: with both processes gone, it is stale.
    let gone = || {
        if alive(bp) || alive(cp) {
            return false;
        }
        if cfg!(windows) {
            let _ = fs::remove_file(broker_state_path());
        }
        !broker_state_path().exists()
    };
    if !hung {
        let _ = close_browser();
        for _ in 0..60 {
            if gone() {
                break;
            }
            sleep_ms(250);
        }
    }
    if gone() {
        return Ok(());
    }
    if alive(bp) {
        out::warn("Chrome did not quit within 15s of being asked; asking the broker to stop it.");
        kill(bp, SIGTERM);
        for _ in 0..100 {
            if gone() {
                break;
            }
            sleep_ms(250);
        }
    }
    if gone() {
        return Ok(());
    }
    out::warn("Still running after 40s; sending SIGKILL.");
    for p in [cp, bp] {
        if alive(p) {
            kill(p, SIGKILL);
        }
    }
    for _ in 0..20 {
        if !alive(cp) && !alive(bp) {
            break;
        }
        sleep_ms(250);
    }
    if alive(cp) {
        return Err(format!("Chrome (pid {cp}) would not exit, even on SIGKILL. Not relaunching on top of it."));
    }
    Ok(())
}
