// Windows on the PORT (core/launch-windows.ts) and the `--show` foreground
// probe (core/windows-foreground.ts).
//
// The port only with BROWSER_AUTOMATION_CDP set (the default is the pipe), and
// to find and quit this user's Chrome from before the move, still on its port.
// scripts/launch-chrome.sh is POSIX (open, pgrep, pkill, nohup), so Windows has
// the script's contract here:
//   * one Chrome per user on the CDP port, with the persistent profile;
//   * idempotent: a Chrome of OURS already serving the port is "already running";
//   * a Chrome on the port that is NOT ours is refused, never driven;
//   * --restart quits ours cleanly (the profile holds the logins), then relaunches;
//   * --status answers only "is anything serving this port".
//
// "Ours" = a chrome.exe/msedge.exe OWNED BY THIS ACCOUNT whose command line
// carries our --remote-debugging-port and no --type=. The owner, not the logon
// session: over SSH (session 0) the person's own desktop Chrome was called
// "another user's" (issue #24). Only `--show` asks about the session. Command lines come from
// PowerShell (Get-CimInstance): nothing else reads another process's command
// line without a native helper, and `wmic` is gone from Windows 11 25H2.
//
// Compiled everywhere so the pure parts are unit-tested; only Windows calls it.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::util::{alive, b64_encode, kill, now_ms, sleep_ms, SIGKILL};
use std::time::Duration;

/// A PowerShell script as -EncodedCommand: base64 of its UTF-16LE text, the one
/// form no quoting layer can alter.
pub fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    b64_encode(&bytes)
}

/// Run a PowerShell script, hidden, and return its stdout; None on failure or timeout.
fn powershell(script: &str, timeout_ms: u64) -> Option<String> {
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encode_command(script)])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut out, &mut s);
        s
    });
    let deadline = now_ms() + timeout_ms;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let s = reader.join().ok()?;
                return st.success().then_some(s);
            }
            Ok(None) if now_ms() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Whose browser counts: this account's, in any logon session; or, for `--show`,
/// the one in this session, because the foreground window always is.
#[derive(Clone, Copy, PartialEq)]
enum Whose {
    Account,
    Session,
}

/// The lines that find OUR browser process on `port` into `$b`.
fn find_ours(port: u16, whose: Whose) -> String {
    // SIDs, never names: over SSH USERDOMAIN reads WORKGROUP while the process
    // belongs to MACHINE\user. An owner that cannot be read is not us.
    let (me, test) = match whose {
        Whose::Account => (
            "$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value",
            "(Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid -eq $me",
        ),
        Whose::Session => ("$sid = [System.Diagnostics.Process]::GetCurrentProcess().SessionId", "$_.SessionId -eq $sid"),
    };
    [
        // The port must END there: '=9223' must not match '=92230'.
        format!(r#"$re = '--remote-debugging-port={port}(\s|"|$)'"#),
        // An administrator sees every user's command lines, so the port alone is not enough.
        me.into(),
        r#"$b = Get-CimInstance Win32_Process -Filter "Name = 'chrome.exe' OR Name = 'msedge.exe'" |"#.into(),
        "  Where-Object { $_.CommandLine -and $_.CommandLine -match $re -and $_.CommandLine -notmatch '--type=' } |".into(),
        format!("  Where-Object {{ {test} }} |"),
        "  Select-Object -First 1".into(),
    ]
    .join("\n")
}

pub fn our_chrome_script(port: u16) -> String {
    [
        "$ProgressPreference = 'SilentlyContinue'".to_string(),
        find_ours(port, Whose::Account),
        "if ($b) { Write-Output ('BA-PID ' + [int]$b.ProcessId + ' ' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($b.CommandLine))) } else { Write-Output 'BA-PID 0' }".into(),
    ]
    .join("\n")
}

/// `BA-PID <pid> [<base64 command line>]`, on whichever line it is.
pub fn parse_our_chrome(out: &str) -> Option<(u32, Option<String>)> {
    for l in out.lines() {
        let Some(rest) = l.trim_end().strip_prefix("BA-PID ") else { continue };
        let mut it = rest.split(' ');
        let pid: u32 = it.next()?.parse().ok()?;
        if pid == 0 {
            return None;
        }
        let cmd = it.next().map(|b| String::from_utf8_lossy(&crate::util::b64_decode(b)).into_owned()).unwrap_or_default();
        return Some((pid, user_data_dir(&cmd)));
    }
    None
}

/// OUR Chrome's browser process on this port, with the profile it was started on.
pub fn our_chrome_process(port: u16) -> Option<(u32, Option<String>)> {
    parse_our_chrome(&powershell(&our_chrome_script(port), 20000)?)
}

pub fn our_chrome_pid(port: u16) -> u32 {
    our_chrome_process(port).map(|p| p.0).unwrap_or(0)
}

/// --user-data-dir from a Windows command line, quoted ("--user-data-dir=C:\a b") or not.
pub fn user_data_dir(cmd: &str) -> Option<String> {
    for open in ["\"--user-data-dir=", "--user-data-dir=\""] {
        if let Some(i) = cmd.find(open) {
            let rest = &cmd[i + open.len()..];
            if let Some(end) = rest.find('"') {
                if end > 0 {
                    return Some(rest[..end].to_string());
                }
            }
        }
    }
    let i = cmd.find("--user-data-dir=")?;
    let rest = &cmd[i + "--user-data-dir=".len()..];
    let v: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
    (!v.is_empty()).then_some(v)
}

/// Is anything answering CDP on this port? (The script's `is_up`.)
pub fn cdp_up(port: u16) -> bool {
    matches!(crate::ws::http_get(&format!("http://127.0.0.1:{port}/json/version"), 2000), Ok((200..=299, _)))
}

/// Does a browser hold this port, also one too busy to answer within `cdp_up`'s two seconds? Free means
/// that a connection is refused, which takes Windows about two seconds: hence the five. Reading a slow answer as "free" started a second
/// Chrome that could not have the port, and then took ANOTHER account's browser for it (CI, 2 Jan 2027).
fn port_taken(port: u16) -> bool {
    let end = now_ms() + 20000;
    loop {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        // Hung up at once (drop): held open, it would be in the way of the question itself.
        match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map(drop) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => return false,
            _ if cdp_up(port) || now_ms() >= end => return true,
            _ => sleep_ms(250),
        }
    }
}

fn wait_gone(pid: u32, ticks: u32) {
    for _ in 0..ticks {
        if !alive(pid as i64) {
            return;
        }
        sleep_ms(250);
    }
}

/// End it if it will not go (taskkill /T /F in the TS CLI: the whole tree).
fn force(pid: u32) {
    let ok = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        kill(pid as i64, SIGKILL);
    }
    wait_gone(pid, 20);
}

/// Quit OUR Chrome on this port, from before the move to the pipe, through the
/// PORT (never the pipe browser), and wait for it to exit.
pub fn stop_port_chrome(port: u16, quit: impl FnOnce(), say: impl Fn(&str)) -> Result<(), String> {
    let pid = our_chrome_pid(port);
    if pid == 0 {
        return Ok(());
    }
    quit();
    wait_gone(pid, 60);
    if alive(pid as i64) {
        say(&format!("Chrome (pid {pid}) did not exit within 15s of being asked to quit; ending it."));
        force(pid);
    }
    if alive(pid as i64) {
        return Err(format!("Chrome on :{port} (pid {pid}) would not exit. Not starting another on its profile."));
    }
    Ok(())
}

pub enum Stopped {
    Quit,
    None,
    NotOurs,
}

/// Quit OUR Chrome on this port (Browser.close, which flushes the profile) and
/// wait until it has really exited and let go of the port.
pub fn stop_our_chrome(port: u16, say: impl Fn(&str)) -> Result<Stopped, String> {
    let pid = our_chrome_pid(port);
    if pid == 0 {
        return Ok(if port_taken(port) { Stopped::NotOurs } else { Stopped::None });
    }
    let _ = crate::cdp::close_browser();
    wait_gone(pid, 40);
    if alive(pid as i64) {
        say(&format!("Chrome (pid {pid}) did not exit within 10s of being asked to quit; ending it."));
        force(pid);
    }
    if alive(pid as i64) {
        return Err(format!("Chrome on :{port} (pid {pid}) would not exit. Not relaunching on top of it."));
    }
    // Chrome releases the port a beat after the process is gone.
    for _ in 0..20 {
        if !cdp_up(port) {
            break;
        }
        sleep_ms(250);
    }
    Ok(Stopped::Quit)
}

pub enum Started {
    AlreadyRunning,
    Launched(u64),
    NotOurs,
    NoChrome,
    Timeout(String),
}

/// Start the automation Chrome on the port unless ours is already serving it.
pub fn start_chrome(port: u16, profile: &str, log: &str) -> Started {
    if port_taken(port) {
        return if our_chrome_pid(port) != 0 { Started::AlreadyRunning } else { Started::NotOurs };
    }
    let Some(exe) = crate::launch::chrome_executable().path else { return Started::NoChrome };
    let _ = std::fs::create_dir_all(profile);
    if let Some(d) = std::path::Path::new(log).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // Keep the previous browser's log: after a restart it has the reason in it.
    if std::fs::metadata(log).map(|m| m.len() > 0).unwrap_or(false) {
        let _ = std::fs::rename(log, format!("{log}.prev"));
    }
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(log) else { return Started::Timeout(log.into()) };
    let mut cmd = std::process::Command::new(&exe);
    cmd.args([format!("--remote-debugging-port={port}"), format!("--user-data-dir={profile}"), "--no-first-run".into(), "--no-default-browser-check".into(), "--disable-background-timer-throttling".into(), "--disable-renderer-backgrounding".into(), crate::broker::STARTUP_ARG.into()])
        .stdin(std::process::Stdio::null());
    if let Ok(g) = f.try_clone() {
        cmd.stdout(g);
    }
    cmd.stderr(f);
    // Detached: Chrome outlives this command. Not hidden: a person sees it.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    if cmd.spawn().is_err() {
        return Started::Timeout(log.into());
    }
    let started = now_ms();
    for _ in 0..240 {
        if cdp_up(port) {
            return Started::Launched(((now_ms() - started) as f64 / 1000.0).round() as u64);
        }
        sleep_ms(250);
    }
    Started::Timeout(log.into())
}

// ── --show: which process owns the foreground window ───────────────────────

/// One PowerShell start-up for both answers (`--show` needs both). Add-Type,
/// deliberately: Reflection.Emit's P/Invoke returned 0 for GetForegroundWindow
/// in the interactive session (see core/windows-foreground.ts).
pub fn probe_script(port: u16) -> String {
    [
        "$ErrorActionPreference = 'Stop'".to_string(),
        "$ProgressPreference = 'SilentlyContinue'".into(),
        "Add-Type -Namespace BrowserAutomation -Name User32 -MemberDefinition @'".into(),
        r#"[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();"#.into(),
        r#"[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr hWnd, out uint processId);"#.into(),
        "'@".into(),
        "$U = [BrowserAutomation.User32]".into(),
        "$h = $U::GetForegroundWindow()".into(),
        "$fg = [uint32]0".into(),
        "if ($h -ne [IntPtr]::Zero) { [void]$U::GetWindowThreadProcessId($h, [ref]$fg) }".into(),
        find_ours(port, Whose::Session),
        "Write-Output ('BA-FG ' + $fg + ' ' + [int]$b.ProcessId)".into(),
    ]
    .join("\n")
}

/// `BA-FG <foreground pid> <browser pid>`, on whichever line it is.
pub fn parse_probe(out: &str) -> Option<(u32, u32)> {
    for l in out.lines() {
        let Some(rest) = l.trim_end().strip_prefix("BA-FG ") else { continue };
        let (a, b) = rest.split_once(' ')?;
        return Some((a.parse().ok()?, b.parse().ok()?));
    }
    None
}

/// (pid owning the foreground window, pid of the automation Chrome); 0 = none.
pub fn windows_foreground(port: u16) -> Option<(u32, u32)> {
    parse_probe(&powershell(&probe_script(port), 15000)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_data_dir_forms() {
        assert_eq!(user_data_dir(r#"chrome.exe "--user-data-dir=C:\a b\p" --x"#).as_deref(), Some(r"C:\a b\p"));
        assert_eq!(user_data_dir(r#"chrome.exe --user-data-dir="C:\a b\p" --x"#).as_deref(), Some(r"C:\a b\p"));
        assert_eq!(user_data_dir(r"chrome.exe --user-data-dir=C:\p --x").as_deref(), Some(r"C:\p"));
        assert_eq!(user_data_dir("chrome.exe --x"), None);
    }

    #[test]
    fn our_chrome_output() {
        let cmd = b64_encode(r#""C:\chrome.exe" "--user-data-dir=C:\Users\a b\p" --remote-debugging-port=9223"#.as_bytes());
        assert_eq!(parse_our_chrome(&format!("noise\r\nBA-PID 4242 {cmd}\r\n")), Some((4242, Some(r"C:\Users\a b\p".into()))));
        assert_eq!(parse_our_chrome("BA-PID 0\r\n"), None);
        assert_eq!(parse_our_chrome(""), None);
    }

    #[test]
    fn a_browser_slow_to_answer_still_holds_its_port() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            sleep_ms(3000); // longer than one question waits
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let _ = s.read(&mut [0u8; 1024]);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            }
        });
        assert!(!cdp_up(port), "one question is not enough: that was the fault");
        assert!(port_taken(port));
    }

    #[test]
    fn a_port_nobody_listens_on_is_free() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!port_taken(port));
    }

    #[test]
    fn probe_output() {
        assert_eq!(parse_probe("#< CLIXML\r\nBA-FG 100 200\r\n"), Some((100, 200)));
        assert_eq!(parse_probe("BA-FG 0 0"), Some((0, 0)));
        assert_eq!(parse_probe("nothing"), None);
    }

    #[test]
    fn scripts_match_the_ts_cli() {
        // The port ends the match, and our session only.
        let s = probe_script(9223);
        assert!(s.contains(r#"$re = '--remote-debugging-port=9223(\s|"|$)'"#));
        assert!(s.contains("$_.SessionId -eq $sid"));
        assert!(s.ends_with("Write-Output ('BA-FG ' + $fg + ' ' + [int]$b.ProcessId)"));
        assert!(!s.contains("GetOwnerSid"));
        // Whose Chrome it is goes by the account, never the session (issue #24).
        let o = our_chrome_script(9223);
        assert!(o.contains("GetOwnerSid") && o.contains(".Sid -eq $me"));
        assert!(!o.contains("SessionId"));
        // -EncodedCommand is base64 of UTF-16LE.
        assert_eq!(encode_command("ab"), "YQBiAA==");
    }
}
