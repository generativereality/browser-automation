// Renderer wake (core/renderer-wake.ts), renderer health (core/renderer-health.ts)
// and --show (core/show.ts). Same budgets, verdicts, wording and probe log.

use crate::cdp::{activate_tab, close_tab, connect, create_tab, list_page_targets, target_ws_url};
use crate::store::{broker_dir, broker_state, cdp_port, uses_pipe};
use crate::util::{env, env_int, exec_out, home_dir, list_processes, Listing, iso_now, now_ms, ps, sleep_ms, uid, R};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    Ok,
    Gone,
    Unattachable,
    Silent,
    WrongAnswer,
    Error,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Gone => "gone",
            Outcome::Unattachable => "unattachable",
            Outcome::Silent => "silent",
            Outcome::WrongAnswer => "wrong-answer",
            Outcome::Error => "error",
        }
    }
}

#[allow(dead_code)]
pub struct Answer {
    pub outcome: Outcome,
    pub ms: u64,
    pub reason: Option<String>,
}

/// Ask ONE existing target's renderer to evaluate `1+1`.
pub fn ask_renderer(target_id: &str, timeout: u64) -> Answer {
    let started = now_ms();
    let ms = || now_ms() - started;
    let ws = match target_ws_url(target_id) {
        Err(e) => return Answer { outcome: Outcome::Error, ms: ms(), reason: Some(e) },
        Ok(None) => {
            return Answer { outcome: Outcome::Gone, ms: ms(), reason: Some("the target vanished before we could attach to it".into()) }
        }
        Ok(Some(w)) => w,
    };
    let mut s = match connect(&ws, timeout) {
        Ok(s) => s,
        Err(msg) => {
            let l = msg.to_lowercase();
            return if l.contains("timed out") || l.contains("timeout") || l.contains("websocket error") {
                Answer {
                    outcome: Outcome::Unattachable,
                    ms: ms(),
                    reason: Some(format!("the target is listed, but its CDP connection would not open within {timeout}ms ({msg})")),
                }
            } else {
                Answer { outcome: Outcome::Error, ms: ms(), reason: Some(msg) }
            };
        }
    };
    let r = s.send("Runtime.evaluate", json!({"expression": "1+1", "returnByValue": true}), timeout);
    s.close();
    match r {
        Ok(v) => {
            let value = v.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null);
            if value == json!(2) {
                Answer { outcome: Outcome::Ok, ms: ms(), reason: None }
            } else {
                let shown = if value.is_null() { "undefined".to_string() } else { value.to_string() };
                Answer { outcome: Outcome::WrongAnswer, ms: ms(), reason: Some(format!("the renderer answered with {shown} instead of 2")) }
            }
        }
        Err(msg) => {
            let l = msg.to_lowercase();
            if l.contains("timed out") || l.contains("timeout") {
                Answer {
                    outcome: Outcome::Silent,
                    ms: ms(),
                    reason: Some(format!("attached to the target, but its renderer did not answer within {timeout}ms")),
                }
            } else {
                Answer { outcome: Outcome::Error, ms: ms(), reason: Some(msg) }
            }
        }
    }
}

fn lsappinfo_front(field: &str) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let asn = exec_out("lsappinfo", &["front"])?.trim().to_string();
    if asn.is_empty() {
        return None;
    }
    exec_out("lsappinfo", &["info", "-only", field, &asn])
}

fn frontmost_app() -> Option<String> {
    let info = lsappinfo_front("bundlepath")?;
    let i = info.find("\"LSBundlePath\"=\"")? + "\"LSBundlePath\"=\"".len();
    Some(info[i..].split('"').next()?.to_string())
}

fn frontmost_pid() -> Option<i64> {
    let info = lsappinfo_front("pid")?;
    let i = info.find("pid")? + 3;
    info[i..].trim_start_matches(|c: char| !c.is_ascii_digit()).split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// Put the operator's app back in front. A Chrome goes by process id: the person's own and this one
/// share a bundle path, and a person working in their own was left with this one in front, their
/// keys going into it. NSRunningApplication needs no permission, unlike System Events.
fn raise_app(bundle: Option<String>, pid: Option<i64>) {
    let Some(b) = bundle else { return };
    if !cfg!(target_os = "macos") {
        return;
    }
    if b.contains("Google Chrome.app") || b.contains("Chromium.app") {
        if let Some(pid) = pid {
            let js = format!("ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid}).activateWithOptions(2)");
            crate::util::exec_ok("osascript", &["-l", "JavaScript", "-e", &js]);
        }
        return;
    }
    crate::util::exec_ok("open", &["-a", &b]);
}

#[allow(dead_code)]
pub struct Ensure {
    pub ok: bool,
    pub woke: bool,
    pub outcome: Outcome,
    pub ms: u64,
    pub reason: Option<String>,
}

/// Make sure `target_id` has a renderer that answers: grace period, then one wake.
pub fn ensure_renderer(target_id: &str, grace: Option<u64>, budget: Option<u64>) -> Ensure {
    let allow_wake = env("BROWSER_AUTOMATION_NO_WAKE").is_none();
    let grace = grace.unwrap_or_else(|| env_int("BROWSER_AUTOMATION_RENDERER_GRACE", 2000));
    let budget = budget.unwrap_or_else(|| env_int("BROWSER_AUTOMATION_RENDERER_BUDGET", 10000));
    let started = now_ms();
    let first = ask_renderer(target_id, grace);
    if first.outcome == Outcome::Ok {
        return Ensure { ok: true, woke: false, outcome: first.outcome, ms: now_ms() - started, reason: None };
    }
    if !allow_wake || (first.outcome != Outcome::Silent && first.outcome != Outcome::Unattachable) {
        return Ensure { ok: false, woke: false, outcome: first.outcome, ms: now_ms() - started, reason: first.reason };
    }
    let previous_app = frontmost_app();
    let previous_pid = frontmost_pid();
    let previous_tab = list_page_targets().ok().and_then(|t| t.first().map(|t| t.id.clone()));
    if let Err(e) = activate_tab(target_id) {
        return Ensure {
            ok: false,
            woke: false,
            outcome: first.outcome,
            ms: now_ms() - started,
            reason: Some(format!("{}; and it could not be activated either ({e})", first.reason.unwrap_or_default())),
        };
    }
    let second = ask_renderer(target_id, budget);
    if let Some(p) = previous_tab.filter(|p| p != target_id) {
        let _ = activate_tab(&p);
    }
    raise_app(previous_app, previous_pid);
    Ensure { ok: second.outcome == Outcome::Ok, woke: true, outcome: second.outcome, ms: now_ms() - started, reason: second.reason }
}

// ── Health ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
pub struct Evidence {
    pub pid: Option<i64>,
    pub rendezvous: Option<bool>,
    pub renderers: Option<i64>,
}

pub struct Attempt {
    pub outcome: Outcome,
    pub budget: u64,
    pub ms: u64,
    pub woke: bool,
    pub reason: Option<String>,
}

pub struct Health {
    pub ok: bool,
    pub ms: u64,
    pub page_targets: usize,
    pub reason: Option<String>,
    pub outcome: Outcome,
    pub verdict: &'static str,
    pub attempts: Vec<Attempt>,
    pub evidence: Option<Evidence>,
}

pub fn verdict(outcome: Outcome, e: Option<&Evidence>) -> &'static str {
    if outcome == Outcome::Ok {
        return "healthy";
    }
    match e {
        Some(e) if e.rendezvous == Some(false) => "wedged",
        Some(e) if e.rendezvous == Some(true) && e.renderers.unwrap_or(0) > 0 => "busy",
        _ => "unknown",
    }
}

/// Create a throwaway tab, make its renderer prove it is alive, close it.
pub fn probe_renderer() -> Health {
    let base = env_int("BROWSER_AUTOMATION_PROBE_TIMEOUT", 5000);
    let max = env_int("BROWSER_AUTOMATION_PROBE_ATTEMPTS", 3).max(1);
    let started = now_ms();
    let page_targets = list_page_targets().map(|t| t.len()).unwrap_or(0);
    let mut tries: Vec<Attempt> = vec![];
    let mut evidence: Option<Evidence> = None;
    let mut ok = false;
    for i in 0..max {
        let budget = base * (1 << i);
        let a = probe_once(budget);
        let good = a.outcome == Outcome::Ok;
        tries.push(a);
        if good {
            ok = true;
            break;
        }
        let e = *evidence.get_or_insert_with(gather_evidence);
        if e.rendezvous == Some(false) {
            break;
        }
        if i + 1 < max {
            sleep_ms(400);
        }
    }
    let last = tries.last();
    let outcome = last.map(|a| a.outcome).unwrap_or(Outcome::Error);
    let h = Health {
        ok,
        ms: now_ms() - started,
        page_targets,
        reason: last.and_then(|a| a.reason.clone()),
        outcome,
        verdict: verdict(outcome, evidence.as_ref()),
        attempts: tries,
        evidence,
    };
    record_probe(&h);
    h
}

fn probe_once(budget: u64) -> Attempt {
    let started = now_ms();
    let target_id = match create_tab("about:blank", Some(budget)) {
        Ok(t) => t,
        Err(e) => {
            return Attempt {
                outcome: Outcome::Error,
                budget,
                ms: now_ms() - started,
                woke: false,
                reason: Some(format!("could not create a target at all: {e}")),
            }
        }
    };
    let r = ensure_renderer(&target_id, Some(budget), Some(budget));
    let _ = close_tab(&target_id);
    Attempt { outcome: r.outcome, budget, ms: now_ms() - started, woke: r.woke, reason: r.reason }
}

pub fn renderers_answer(target_id: &str, timeout: u64) -> Option<String> {
    let r = ask_renderer(target_id, timeout);
    if r.outcome == Outcome::Ok {
        None
    } else {
        Some(r.reason.unwrap_or_else(|| r.outcome.as_str().into()))
    }
}

/// The port actually being talked to (BROWSER_AUTOMATION_CDP may name another).
pub fn target_port() -> u16 {
    if let Some(x) = env("BROWSER_AUTOMATION_CDP") {
        if let Ok(u) = crate::ws::parse_url(&x) {
            if u.port > 0 {
                return u.port;
            }
        }
    }
    cdp_port()
}

fn chrome_processes() -> (Option<i64>, Option<i64>) {
    let Listing::Ok(out) = list_processes("ps", &["-Ao", "pid=,ppid=,uid=,command="]) else { return (None, None) };
    let me = uid().to_string();
    let rows: Vec<(i64, i64, String, String)> = out
        .lines()
        .filter_map(|l| {
            let (pid, rest) = token(l)?;
            let (ppid, rest) = token(rest)?;
            let (u, cmd) = token(rest)?;
            Some((pid.parse().ok()?, ppid.parse().ok()?, u.to_string(), cmd.trim_start().to_string()))
        })
        .collect();
    let is_renderer = |c: &str| c.contains("--type=renderer");
    if uses_pipe() {
        let Some(st) = broker_state() else { return (None, None) };
        let chrome_pid = st.get("chromePid").and_then(|p| p.as_i64()).unwrap_or(-1);
        let profile = st.get("profile").and_then(|p| p.as_str()).unwrap_or("").to_string();
        if !rows.iter().any(|r| r.0 == chrome_pid) {
            return (None, None);
        }
        let n = rows
            .iter()
            .filter(|r| r.2 == me && is_renderer(&r.3))
            .filter(|r| r.1 == chrome_pid || r.3.contains(&format!("--user-data-dir={profile}")))
            .count();
        return (Some(chrome_pid), Some(n as i64));
    }
    let flag = format!("--remote-debugging-port={}", target_port());
    let (mut browser, mut renderers) = (None, 0);
    for (pid, _, u, cmd) in rows {
        if u != me || !cmd.contains(&flag) {
            continue;
        }
        let exe = cmd.split(" --").next().unwrap_or("").to_lowercase();
        if !["chrome", "chromium", "brave", "msedge", "thorium"].iter().any(|n| exe.contains(n)) {
            continue;
        }
        if is_renderer(&cmd) {
            renderers += 1;
        } else if !cmd.contains("--type=") {
            browser = Some(pid);
        }
    }
    (browser, Some(renderers))
}

/// One whitespace-delimited column off the front of a `ps` line, and the rest.
pub fn token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    Some((&s[..end], &s[end..]))
}

pub fn browser_pid() -> Option<i64> {
    chrome_processes().0
}

pub fn rendezvous_registered(pid: Option<i64>) -> Option<bool> {
    let pid = pid?;
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = exec_out("launchctl", &["print", &format!("gui/{}", uid())])?;
    Some(out.contains(&format!("MachPortRendezvousServer.{pid}")))
}

pub fn gather_evidence() -> Evidence {
    let (browser, renderers) = chrome_processes();
    Evidence { pid: browser, renderers: if browser.is_none() { None } else { renderers }, rendezvous: rendezvous_registered(browser) }
}

pub fn chrome_log_path() -> String {
    if let Some(l) = env("BROWSER_AUTOMATION_LOG") {
        return l;
    }
    if uses_pipe() {
        return ps(&broker_dir().join("chrome.log"));
    }
    let tmp = if cfg!(windows) {
        ps(&std::env::temp_dir())
    } else {
        env("TMPDIR").map(|t| t.trim_end_matches('/').to_string()).unwrap_or_else(|| "/tmp".into())
    };
    format!("{tmp}/chrome-{}.log", target_port())
}

fn probe_log_path() -> String {
    env("BROWSER_AUTOMATION_PROBE_LOG").unwrap_or_else(|| ps(&home_dir().join(".browser-automation").join("renderer-probes.jsonl")))
}

fn evidence_json(e: &Evidence) -> Value {
    json!({"pid": e.pid, "renderers": e.renderers, "rendezvous": e.rendezvous})
}

fn record_probe(h: &Health) {
    let mut line = json!({
        "t": iso_now(),
        "ok": h.ok,
        "verdict": h.verdict,
        "outcome": h.outcome.as_str(),
        "ms": h.ms,
        "attempts": h.attempts.iter().map(|a| json!({"outcome": a.outcome.as_str(), "ms": a.ms, "budget": a.budget, "woke": a.woke})).collect::<Vec<_>>(),
        "pageTargets": h.page_targets,
    });
    if let Some(e) = &h.evidence {
        line["evidence"] = evidence_json(e);
    }
    let path = probe_log_path();
    let p = std::path::Path::new(&path);
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    if fs::metadata(p).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        if let Ok(t) = fs::read_to_string(p) {
            let lines: Vec<&str> = t.split('\n').collect();
            let kept = lines[lines.len().saturating_sub(500)..].join("\n");
            let _ = fs::write(p, if kept.ends_with('\n') { kept } else { kept + "\n" });
        }
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}

pub struct ProbeStats {
    pub n: usize,
    pub failures: usize,
    pub median: i64,
    pub worst: i64,
}

pub fn recent_probe_stats() -> Option<ProbeStats> {
    let t = fs::read_to_string(probe_log_path()).ok()?;
    let lines: Vec<&str> = t.trim().split('\n').collect();
    let rows: Vec<Value> = lines[lines.len().saturating_sub(50)..].iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if rows.is_empty() {
        return None;
    }
    let ok = |r: &Value| r.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let mut ok_ms: Vec<i64> = rows.iter().filter(|r| ok(r)).filter_map(|r| r.get("ms").and_then(|m| m.as_f64()).map(|m| m as i64)).collect();
    ok_ms.sort();
    Some(ProbeStats {
        n: rows.len(),
        failures: rows.iter().filter(|r| !ok(r)).count(),
        median: if ok_ms.is_empty() { -1 } else { ok_ms[ok_ms.len() / 2] },
        worst: *ok_ms.last().unwrap_or(&-1),
    })
}

fn evidence_lines(e: &Evidence) -> Vec<String> {
    let mach = match e.rendezvous {
        Some(true) => format!("registered for pid {} — the permanent failure's signature is ABSENT", e.pid.unwrap_or(0)),
        Some(false) => format!("NOT REGISTERED for pid {} — this is the permanent failure", e.pid.unwrap_or(0)),
        None => format!(
            "could not check ({}not macOS or launchctl unavailable)",
            match e.pid {
                Some(p) => format!("pid {p}, "),
                None => "browser pid unknown, ".into(),
            }
        ),
    };
    let rend = match e.renderers {
        None => "could not count".to_string(),
        Some(n) => format!("{n} live renderer process(es) for this browser"),
    };
    vec![format!("  mach service: {mach}"), format!("  renderers:    {rend}")]
}

fn cheap_recovery() -> Vec<String> {
    [
        "Try these first, cheapest first:",
        "",
        "  1. Run the command again. A new tab's renderer has been measured taking",
        "     12s and more on a loaded machine, and it is not broken, only late.",
        "  2. Use a tab that already works. An existing tab navigates same-origin",
        "     without needing a new renderer, so it keeps working throughout:",
        "       browser-automation list",
        "       browser-automation eval -t <id> \"location.href='<url>'\"",
        "  3. browser-automation doctor   — re-measures, and prints recent probe times.",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

pub fn explain_renderer_failure(h: &Health) -> String {
    let e = h.evidence.unwrap_or_else(gather_evidence);
    let verdict = h.verdict;
    let tried = if h.attempts.is_empty() { 1 } else { h.attempts.len() };
    let longest = h.attempts.iter().map(|a| a.budget).max().unwrap_or(0);
    let woke = h.attempts.iter().any(|a| a.woke);
    let mut lines: Vec<String> = vec![
        "Chrome did not give a new tab a working renderer.".into(),
        "".into(),
        format!("  probe:        {tried} attempt(s), longest budget {longest}ms, {}ms total", h.ms),
        format!("                {}", h.reason.clone().unwrap_or_else(|| "no renderer answered".into())),
    ];
    if woke {
        lines.push("                (it was also activated to force a renderer, and still did not answer)".into());
    }
    lines.push(format!("  page targets: {}   (context only — NOT the cause; a healthy Chrome has", h.page_targets));
    lines.push("                been driven to 421 tabs with every renderer alive)".into());
    lines.extend(evidence_lines(&e));
    lines.push("".into());
    let pid = e.pid.unwrap_or(0);
    let push = |lines: &mut Vec<String>, v: &[&str]| lines.extend(v.iter().map(|s| s.to_string()));
    if verdict == "wedged" {
        push(&mut lines, &["VERDICT: this browser process can never make a renderer again.", ""]);
        lines.push(format!("Chrome registers \"com.google.Chrome.MachPortRendezvousServer.{pid}\" once, at"));
        push(
            &mut lines,
            &[
                "startup, and every child process looks that name up to receive its shared",
                "memory. The name is gone, so every renderer Chrome launches from now on exits",
                "within milliseconds. Nothing re-registers it, and closing tabs does not help.",
                "",
                "This is NOT the site blocking automation. Two tells: same-origin navigations in",
                "tabs that already work keep working (they reuse a renderer that exists), and",
                "cross-origin ones fail with ERR_ABORTED (site isolation needs a new renderer).",
                "",
            ],
        );
        lines.extend(cheap_recovery());
        push(
            &mut lines,
            &[
                "",
                "Only then, and only because the signature above is confirmed present, a restart",
                "is the real fix:",
                "",
                "  browser-automation launch --restart     # closes ALL tabs, for EVERY session",
                "",
                "Other sessions are driving this Chrome. Their open tabs go with it, and they",
                "will not be told why — agree on it first. `browser-automation list` shows who",
                "holds what.",
            ],
        );
    } else if verdict == "busy" {
        push(&mut lines, &["VERDICT: Chrome is NOT in the permanent, restart-only state.", ""]);
        lines.push(format!("Its Mach rendezvous service is registered and {} renderer processes are", e.renderers.unwrap_or(0)));
        lines.push("alive. Both are absent in that failure, so whatever this is, a restart is not".into());
        lines.push(format!("the fix for it — the probe asked {tried} times, waited up to {longest}ms, and did not"));
        push(&mut lines, &["get an answer. That happens on a loaded machine and it usually clears by itself.", ""]);
        lines.extend(cheap_recovery());
        push(
            &mut lines,
            &[
                "",
                "Do NOT restart Chrome on the strength of this message. `launch --restart` closes",
                "every tab of every session sharing this browser, and the evidence above says",
                "this is not the failure a restart fixes.",
            ],
        );
    } else {
        push(
            &mut lines,
            &[
                "VERDICT: undiagnosed — and specifically, NOT confirmed as the permanent failure.",
                "",
                "The probe failed, but the signature of the restart-only condition (an ABSENT",
                "Mach rendezvous service) could not be confirmed, so this may equally be a slow",
                "or heavily loaded browser. Those need opposite responses, and guessing wrong",
                "costs every session on this browser its tabs.",
                "",
            ],
        );
        lines.extend(cheap_recovery());
        push(&mut lines, &["", "If it keeps failing, get the corroboration before doing anything drastic:", "", "  browser-automation doctor"]);
        lines.push(format!("  tail -50 {}", chrome_log_path()));
        push(
            &mut lines,
            &[
                "",
                "A `doctor` that reports the Mach service ABSENT is the permanent failure, and",
                "only that justifies `launch --restart` — which closes every tab for every",
                "session sharing this Chrome.",
            ],
        );
    }
    lines.join("\n")
}

pub fn may_be_renderer_failure(m: &str) -> bool {
    let l = m.to_lowercase();
    ["page.enable timed out", "target.createtarget timed out", "net::err_aborted", "runtime.evaluate timed out", "render process gone", "cdp connect timeout"]
        .iter()
        .any(|p| l.contains(p))
}

/// Run `f`; if it fails in a way a renderer failure could explain, probe and attach the diagnosis.
pub fn with_diagnosis<T>(f: impl FnOnce() -> R<T>) -> R<T> {
    match f() {
        Ok(v) => Ok(v),
        Err(e) => {
            if !may_be_renderer_failure(&e) {
                return Err(e);
            }
            let h = probe_renderer();
            if h.ok {
                return Err(e);
            }
            Err(format!("{e}\n\n{}", explain_renderer_failure(&h)))
        }
    }
}

// ── --show ─────────────────────────────────────────────────────────────────

#[derive(PartialEq)]
pub enum Show {
    Shown,
    NotFrontmost,
    Unsupported,
}

pub fn wants_show(flag: bool) -> bool {
    flag || env("BAC_SHOW_TAB").map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on")).unwrap_or(false)
}

fn our_chrome_is_frontmost() -> Option<bool> {
    if let Some(inj) = env("BROWSER_AUTOMATION_TEST_FRONTMOST") {
        return Some(inj == "chrome");
    }
    if cfg!(windows) {
        // GetForegroundWindow's owner vs our browser process, from one PowerShell
        // call. A 0 on either side is "cannot say", never "yes".
        let (fg, browser) = crate::winlaunch::windows_foreground(target_port())?;
        if fg == 0 || browser == 0 {
            return None;
        }
        return Some(fg == browser);
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let front = frontmost_pid()?;
    let ours = browser_pid()?;
    Some(front == ours)
}

pub fn show_tab(target_id: &str) -> Show {
    match our_chrome_is_frontmost() {
        None => Show::Unsupported,
        Some(false) => Show::NotFrontmost,
        Some(true) => {
            if activate_tab(target_id).is_err() {
                return Show::Unsupported;
            }
            Show::Shown
        }
    }
}

pub fn describe_not_shown(o: &Show) -> Option<&'static str> {
    match o {
        Show::NotFrontmost => Some("Tab not shown: another app (or another Chrome) is in front, and --show never brings this Chrome over it. It selects the tab once the automation Chrome is in front."),
        Show::Unsupported => Some("Tab not shown: cannot tell which app is in front here (supported on macOS and Windows), so --show did nothing rather than risk taking the screen."),
        Show::Shown => None,
    }
}
