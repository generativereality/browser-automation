// Tidying in passing, and the look inside a page before closing it (core/tidy.ts,
// which says why).

use crate::allowlist::active_allowlist;
use crate::cdp::{close_tab, connect, list_page_targets, target_ws_url, Target};
use crate::store::{active_context_name, delete_session, list_sessions};
use crate::tabs::*;
use crate::util::{env, home_dir, iso_now, now_ms, parse_iso_ms, take};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

const LOOK_MS: u64 = 3000;
const EVERY_MS: u64 = 3600_000;
const CLOSE_IDLE_MS: u64 = 2 * 3600_000;
const REST_IDLE_MS: u64 = 30 * 60_000;
const MAX_PER_PASS: usize = 25;
/// Identical to LOOK_JS in core/tidy.ts (test/tidy.test.mjs compares them).
const LOOK_JS: &str = include_str!("look.js");

pub struct Look {
    pub typed: bool,
    pub showing: bool,
}

fn home() -> PathBuf {
    home_dir().join(".browser-automation")
}

fn closed_log() -> PathBuf {
    home().join("closed-tabs.jsonl")
}

pub fn in_parallel<T: Sync, O: Send>(items: &[T], f: impl Fn(&T) -> O + Sync) -> Vec<O> {
    std::thread::scope(|sc| {
        let hs: Vec<_> = items.iter().map(|x| sc.spawn(|| f(x))).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

/// None = the page did not answer, or this agent may not read that site.
pub fn look_inside(t: &Target) -> Option<Look> {
    if active_allowlist().is_some() {
        return None;
    }
    let ws = target_ws_url(&t.id).ok()??;
    let mut s = connect(&ws, LOOK_MS).ok()?;
    let r = s.send("Runtime.evaluate", json!({"expression": LOOK_JS, "returnByValue": true}), LOOK_MS);
    s.close();
    let r = r.ok()?;
    let v = r.get("result")?.get("value")?;
    let b = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    b("look").then(|| Look { typed: b("typed"), showing: b("showing") })
}

/// Why a tab that could otherwise be closed must not be, or None.
pub fn reason_to_ask(l: Option<&Look>) -> Option<&'static str> {
    match l {
        None => Some("could not look inside it, so something may be typed there"),
        Some(l) if l.typed => Some("something is typed or chosen in it"),
        Some(l) if l.showing => Some("it is showing in a Chrome window"),
        _ => None,
    }
}

/// Close a tab for good: the tab, its record, its sessions, and a line to reopen it by.
pub fn close_left_tab(t: &Target, rec: Option<&TabRecord>) -> bool {
    if !close_tab(&t.id).unwrap_or(false) {
        return false;
    }
    delete_tab(&t.id);
    for s in list_sessions() {
        if s.target_id == t.id {
            delete_session(&s.name);
        }
    }
    let mut m = Map::new();
    m.insert("closedAt".into(), json!(iso_now()));
    m.insert("url".into(), json!(t.url()));
    m.insert("title".into(), json!(t.title()));
    if let Some(r) = rec {
        if let Some(x) = &r.session {
            m.insert("session".into(), json!(x));
        }
        if let Some(x) = &r.context {
            m.insert("context".into(), json!(x));
        }
        m.insert("lastUsedAt".into(), json!(r.last_used_at));
    }
    let _ = fs::create_dir_all(home());
    let mut o = fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    if let Ok(mut f) = o.open(closed_log()) {
        let _ = f.write_all(format!("{}\n", Value::Object(m)).as_bytes());
    }
    true
}

fn lifecycle(target_id: &str, state: &str) -> bool {
    let Ok(Some(ws)) = target_ws_url(target_id) else { return false };
    let Ok(mut s) = connect(&ws, LOOK_MS) else { return false };
    let ok = s.send("Page.setWebLifecycleState", json!({"state": state}), LOOK_MS).is_ok();
    s.close();
    ok
}

/// Wake a resting tab before a command uses it.
pub fn wake(target_id: &str) {
    if load_tab(target_id).is_some_and(|r| r.rested_at.is_some()) {
        lifecycle(target_id, "active");
    }
}

/// Wake every resting tab: `-F` names an iframe, and which tab it is in is not known.
pub fn wake_all() {
    let resting: Vec<_> = list_tab_records().into_iter().filter(|r| r.rested_at.is_some()).collect();
    in_parallel(&resting, |r| {
        if lifecycle(&r.target_id, "active") {
            mark_rested(&r.target_id, false);
        }
    });
}

fn setting(name: &str, fallback: u64) -> Option<u64> {
    match env(name) {
        Some(v) => parse_duration(&v).ok(),
        None => Some(fallback),
    }
}

/// True once an hour per Chrome; stamps the hour before the work.
fn due() -> bool {
    let Some(every) = setting("BAC_TIDY_EVERY", EVERY_MS) else { return false };
    let f = home().join(format!("tidied-{}", active_context_name().unwrap_or_else(|| "default".into())));
    let last = fs::read_to_string(&f).ok().and_then(|t| t.trim().parse::<u64>().ok());
    if last.is_some_and(|l| now_ms().saturating_sub(l) < every) {
        return false;
    }
    let _ = fs::create_dir_all(home());
    fs::write(&f, now_ms().to_string()).is_ok()
}

fn site(url: &str) -> String {
    match url.split_once("://") {
        Some((_, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host = host.rsplit('@').next().unwrap_or("");
            if host.is_empty() { take(url, 40) } else { host.into() }
        }
        None => take(url, 40),
    }
}

enum Did {
    Closed(String),
    Rested,
    Nothing,
}

/// The hourly pass. Returns the line to print, or None when there was nothing to say.
pub fn tidy_in_passing(current: &str) -> Option<String> {
    let mode = env("BAC_TIDY").unwrap_or_else(|| "close".into());
    if (mode != "rest" && mode != "close") || active_allowlist().is_some() {
        return None;
    }
    let close_idle = setting("BAC_TIDY_IDLE", CLOSE_IDLE_MS)?;
    let rest_idle = setting("BAC_TIDY_IDLE", REST_IDLE_MS)?;
    if !due() {
        return None;
    }
    let recs: Vec<_> = list_tab_records().into_iter().filter(|r| r.opened && r.target_id != current).collect();
    if recs.is_empty() {
        return None;
    }
    let now = now_ms();
    let mut work: Vec<(Target, TabRecord)> =
        list_page_targets().ok()?.into_iter().filter_map(|t| recs.iter().find(|r| r.target_id == t.id).cloned().map(|r| (t, r))).collect();
    work.sort_by_key(|(_, r)| parse_iso_ms(&r.last_used_at).unwrap_or(0));
    // A page from this computer's disk is often one put up for the person to read.
    let may_close = |t: &Target, r: &TabRecord| {
        mode == "close" && !t.url().to_ascii_lowercase().starts_with("file:") && judge(Some(r), close_idle, now).0 == Verdict::Close
    };
    work.retain(|(t, r)| may_close(t, r) || restable(r, rest_idle, now));
    work.truncate(MAX_PER_PASS);
    let did = in_parallel(&work, |(t, was)| {
        let look = look_inside(t);
        // Used while we looked: leave it.
        let (Some(look), Some(rec)) = (look, load_tab(&t.id).filter(|r| r.last_used_at == was.last_used_at)) else { return Did::Nothing };
        if may_close(t, was) && reason_to_ask(Some(&look)).is_none() {
            return if close_left_tab(t, Some(&rec)) { Did::Closed(site(t.url())) } else { Did::Nothing };
        }
        if look.showing || !restable(&rec, rest_idle, now) {
            return Did::Nothing;
        }
        // Marked first: a command that comes in between then wakes it.
        mark_rested(&t.id, true);
        if lifecycle(&t.id, "frozen") && load_tab(&t.id).is_some_and(|r| r.last_used_at == rec.last_used_at) {
            return Did::Rested;
        }
        // It did not take, or a command started using the tab meanwhile.
        lifecycle(&t.id, "active");
        mark_rested(&t.id, false);
        Did::Nothing
    });
    let closed: Vec<&str> = did.iter().filter_map(|d| if let Did::Closed(s) = d { Some(s.as_str()) } else { None }).collect();
    let rested = did.iter().filter(|d| matches!(d, Did::Rested)).count();
    let mut said = vec![];
    if !closed.is_empty() {
        said.push(format!(
            "closed {} tab(s) left by agents that have ended ({}{}; all in {})",
            closed.len(),
            closed[..closed.len().min(5)].join(", "),
            if closed.len() > 5 { ", …" } else { "" },
            closed_log().display()
        ));
    }
    if rested > 0 {
        said.push(format!("{rested} idle tab(s) now rest until their next command"));
    }
    if said.is_empty() { None } else { Some(format!("Tidied in passing: {}.", said.join("; "))) }
}
