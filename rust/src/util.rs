// Small helpers the TS CLI got from Node: time, base64, env, home, process checks.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type R<T> = Result<T, String>;

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `new Date().toISOString()`
pub fn iso_now() -> String {
    iso_from_ms(now_ms())
}

pub fn iso_from_ms(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        millis
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// `Date.parse` for the ISO strings this CLI writes (YYYY-MM-DDTHH:MM:SS(.mmm)Z).
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let n = |a: usize, l: usize| -> Option<i64> { s.get(a..a + l)?.parse().ok() };
    let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 2)?, n(8, 2)?, n(11, 2)?, n(14, 2)?, n(17, 2)?);
    let mut ms = 0;
    if b.get(19) == Some(&b'.') {
        ms = n(20, 3).unwrap_or(0);
    }
    let days = days_from_civil(y, mo as u32, d as u32);
    Some(((days * 86400 + h * 3600 + mi * 60 + se) * 1000 + ms) as u64)
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(p);
        }
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn env_int(name: &str, fallback: u64) -> u64 {
    match env(name).and_then(|v| v.trim().parse::<f64>().ok()) {
        Some(v) if v.is_finite() && v > 0.0 => v.floor() as u64,
        _ => fallback,
    }
}

pub fn set_env(name: &str, value: Option<&str>) {
    match value {
        Some(v) => std::env::set_var(name, v),
        None => std::env::remove_var(name),
    }
}

#[cfg(unix)]
pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}
/// Windows has no uid; only `doctor` shows it, and the port does not use it.
#[cfg(not(unix))]
pub fn uid() -> u32 {
    0
}

pub fn pid() -> u32 {
    std::process::id()
}

/// `process.kill(pid, 0)`
#[cfg(unix)]
pub fn alive(pid: i64) -> bool {
    pid > 0 && unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
}
#[cfg(windows)]
pub fn alive(pid: i64) -> bool {
    pid > 0 && pid <= u32::MAX as i64 && crate::win::alive(pid as u32)
}

#[cfg(unix)]
pub fn kill(pid: i64, sig: i32) -> bool {
    pid > 0 && unsafe { libc::kill(pid as libc::pid_t, sig) } == 0
}
/// Windows has no signals: like Node's `process.kill`, any signal ends the
/// process (only that one; a broker's Chrome then exits as its pipe closes).
#[cfg(windows)]
pub fn kill(pid: i64, _sig: i32) -> bool {
    pid > 0 && pid <= u32::MAX as i64 && crate::win::terminate(pid as u32)
}
#[cfg(unix)]
pub const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
pub const SIGKILL: i32 = libc::SIGKILL;
#[cfg(windows)]
pub const SIGTERM: i32 = 15;
#[cfg(windows)]
pub const SIGKILL: i32 = 9;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// A random-enough token (WebSocket keys, Windows pipe names): no crypto needed for either.
pub fn random_hex(n: usize) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    while s.len() < n {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(now_ms());
        h.write_u32(pid());
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s.truncate(n);
    s
}

/// JS `String.prototype.slice(0, n)` on characters (close enough to UTF-16 units for display).
pub fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `padEnd`
pub fn pad(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len >= n {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(n - len))
    }
}

/// `.replace(/\s+/g, ' ')`
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

/// Run a program and capture stdout, like execFileSync with stderr ignored.
pub fn exec_out(prog: &str, args: &[&str]) -> Option<String> {
    let o = std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !o.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// What asking for the running programs came to (core/process-list.ts, which says why).
pub enum Listing {
    Ok(String),
    /// It ran and found nothing, or could not be run.
    Nothing,
    /// It did not answer in time: nobody may read this as "no".
    Unknown,
}

pub const LISTING_HANGS: &str = "this computer did not list its running programs in time. Restarting the computer usually clears that; until then some checks here are skipped";

/// `ps`/`pgrep` with a time limit. One that does not answer may not die when
/// killed either, so it is left behind and never waited for.
pub fn list_processes(prog: &str, args: &[&str]) -> Listing {
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    static HUNG: AtomicBool = AtomicBool::new(false);
    if HUNG.load(Ordering::Relaxed) {
        return Listing::Unknown;
    }
    let limit = env("BROWSER_AUTOMATION_LIST_TIMEOUT").and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(5000u64);
    let Ok(mut child) = std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Listing::Nothing;
    };
    let Some(mut out) = child.stdout.take() else { return Listing::Nothing };
    let child = Arc::new(Mutex::new(child));
    let waiting = child.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = out.read_to_end(&mut buf);
        // Polled, so the lock is free for the kill below.
        let ok = loop {
            match waiting.lock().map(|mut c| c.try_wait()) {
                Ok(Ok(Some(s))) => break s.success(),
                Ok(Ok(None)) => std::thread::sleep(std::time::Duration::from_millis(2)),
                _ => break false,
            }
        };
        let _ = tx.send(ok.then(|| String::from_utf8_lossy(&buf).into_owned()));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(limit)) {
        Ok(Some(s)) => Listing::Ok(s),
        Ok(None) => Listing::Nothing,
        Err(_) => {
            HUNG.store(true, Ordering::Relaxed);
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
            }
            Listing::Unknown
        }
    }
}

/// Does a process of this user have `text` on its command line? None = cannot tell.
pub fn process_with(text: &str) -> Option<bool> {
    match list_processes("pgrep", &["-u", &uid().to_string(), "-f", "--", text]) {
        Listing::Ok(_) => Some(true),
        Listing::Nothing => Some(false),
        Listing::Unknown => None,
    }
}

pub fn exec_ok(prog: &str, args: &[&str]) -> bool {
    std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `path.resolve(p)` against the current directory (no symlink resolution, like Node).
pub fn resolve_path(p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    let abs = if pb.is_absolute() { pb } else { std::env::current_dir().unwrap_or_default().join(pb) };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn ps(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Append `arg` to a command line the way CommandLineToArgvW (and the CRT) splits it back.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn push_win_arg(cmd: &mut String, arg: &str) {
    if !cmd.is_empty() {
        cmd.push(' ');
    }
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        cmd.push_str(arg);
        return;
    }
    cmd.push('"');
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
        } else {
            if c == '"' {
                cmd.push_str(&"\\".repeat(slashes + 1));
            }
            slashes = 0;
        }
        cmd.push(c);
    }
    cmd.push_str(&"\\".repeat(slashes));
    cmd.push('"');
}

#[cfg(test)]
mod tests {
    use super::push_win_arg;

    fn line(args: &[&str]) -> String {
        let mut s = String::new();
        for a in args {
            push_win_arg(&mut s, a);
        }
        s
    }

    #[test]
    fn windows_command_line_quoting() {
        assert_eq!(
            line(&[r"C:\Program Files\Google\Chrome\Application\chrome.exe", "--no-first-run"]),
            r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --no-first-run"#
        );
        assert_eq!(line(&[r"--user-data-dir=C:\Users\a b\p"]), r#""--user-data-dir=C:\Users\a b\p""#);
        assert_eq!(line(&[r"C:\dir with space\"]), r#""C:\dir with space\\""#);
        assert_eq!(line(&[r#"say "hi""#, ""]), r#""say \"hi\"" """#);
        assert_eq!(line(&[r"C:\plain\path"]), r"C:\plain\path");
    }
}
