// Which tabs did THIS agent open? (core/tabs.ts) One JSON file per tab the CLI
// touched, keyed by targetId, under ~/.browser-automation/tabs/.

use crate::store::active_context_name;
use crate::util::{alive, env, home_dir, iso_now, now_ms, parse_iso_ms};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Agent {
    pub id: Option<String>,
    pub pid: Option<i64>,
}

impl Agent {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        if let Some(i) = &self.id {
            m.insert("id".into(), json!(i));
        }
        if let Some(p) = self.pid {
            m.insert("pid".into(), json!(p));
        }
        Value::Object(m)
    }
    fn from_json(v: Option<&Value>) -> Option<Agent> {
        let v = v?;
        let a = Agent { id: v.get("id").and_then(|x| x.as_str()).map(String::from), pid: v.get("pid").and_then(|x| x.as_i64()) };
        if a.id.is_none() && a.pid.is_none() { None } else { Some(a) }
    }
}

#[derive(Clone, Debug)]
pub struct TabRecord {
    pub target_id: String,
    pub opened: bool,
    pub opened_at: Option<String>,
    pub opened_by: Option<Agent>,
    pub session: Option<String>,
    pub context: Option<String>,
    pub last_used_at: String,
    pub last_used_by: Option<Agent>,
    /// Equal to last_used_at when a CLI that wakes resting tabs wrote it (core/tabs.ts).
    pub wakes_at: Option<String>,
    pub rested_at: Option<String>,
    pub raised_at: Option<String>,
}

impl TabRecord {
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("targetId".into(), json!(self.target_id));
        m.insert("opened".into(), json!(self.opened));
        if let Some(x) = &self.opened_at {
            m.insert("openedAt".into(), json!(x));
        }
        if let Some(x) = &self.opened_by {
            m.insert("openedBy".into(), x.to_json());
        }
        if let Some(x) = &self.session {
            m.insert("session".into(), json!(x));
        }
        if let Some(x) = &self.context {
            m.insert("context".into(), json!(x));
        }
        m.insert("lastUsedAt".into(), json!(self.last_used_at));
        if let Some(x) = &self.last_used_by {
            m.insert("lastUsedBy".into(), x.to_json());
        }
        for (k, v) in [("wakesAt", &self.wakes_at), ("restedAt", &self.rested_at), ("raisedAt", &self.raised_at)] {
            if let Some(x) = v {
                m.insert(k.into(), json!(x));
            }
        }
        Value::Object(m)
    }
    fn from_json(v: &Value) -> Option<TabRecord> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        Some(TabRecord {
            target_id: s("targetId")?,
            opened: v.get("opened").and_then(|x| x.as_bool()).unwrap_or(false),
            opened_at: s("openedAt"),
            opened_by: Agent::from_json(v.get("openedBy")),
            session: s("session"),
            context: s("context"),
            last_used_at: s("lastUsedAt").unwrap_or_default(),
            last_used_by: Agent::from_json(v.get("lastUsedBy")),
            wakes_at: s("wakesAt"),
            rested_at: s("restedAt"),
            raised_at: s("raisedAt"),
        })
    }
}

/// Who is running this command, as far as the environment says.
pub fn current_agent() -> Option<Agent> {
    let id = env("BAC_OWNER").or_else(|| env("CLAUDE_CODE_SESSION_ID"));
    let pid = env("BAC_OWNER_PID").or_else(|| env("CLAUDE_PID")).and_then(|p| p.trim().parse::<i64>().ok()).filter(|p| *p > 0);
    if id.is_none() && pid.is_none() { None } else { Some(Agent { id, pid }) }
}

/// Some(true) running, Some(false) ended, None cannot tell (no pid recorded).
pub fn agent_running(a: Option<&Agent>) -> Option<bool> {
    let pid = a?.pid?;
    Some(alive(pid) || {
        #[cfg(unix)]
        {
            // EPERM: it exists, it is just not ours to signal.
            let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
            r != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
        #[cfg(not(unix))]
        {
            false
        }
    })
}

pub fn same_agent(a: Option<&Agent>, b: Option<&Agent>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    if let (Some(x), Some(y)) = (&a.id, &b.id) {
        return x == y;
    }
    a.pid.is_some() && a.pid == b.pid
}

fn dir() -> PathBuf {
    home_dir().join(".browser-automation").join("tabs")
}

fn file(target_id: &str) -> PathBuf {
    let safe: String = target_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    dir().join(format!("{safe}.json"))
}

pub fn load_tab(target_id: &str) -> Option<TabRecord> {
    let t = fs::read_to_string(file(target_id)).ok()?;
    TabRecord::from_json(&serde_json::from_str(&t).ok()?)
}

fn save(r: &TabRecord) {
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(file(&r.target_id), serde_json::to_string_pretty(&r.to_json()).unwrap_or_default());
}

/// This CLI just created `target_id`.
pub fn record_opened(target_id: &str, session: Option<&str>) {
    let now = iso_now();
    let me = current_agent();
    save(&TabRecord {
        target_id: target_id.into(),
        opened: true,
        opened_at: Some(now.clone()),
        opened_by: me.clone(),
        session: session.map(String::from),
        context: active_context_name(),
        wakes_at: Some(now.clone()),
        last_used_at: now,
        last_used_by: me,
        rested_at: None,
        raised_at: None,
    });
}

/// A command just used `target_id` (found, bound, or opened earlier).
pub fn record_used(target_id: &str, session: Option<&str>) {
    let me = current_agent();
    let mut r = load_tab(target_id).unwrap_or(TabRecord {
        target_id: target_id.into(),
        opened: false,
        opened_at: None,
        opened_by: None,
        session: None,
        context: active_context_name(),
        last_used_at: String::new(),
        last_used_by: None,
        wakes_at: None,
        rested_at: None,
        raised_at: None,
    });
    if let Some(s) = session {
        r.session = Some(s.into());
    }
    r.last_used_at = iso_now();
    r.wakes_at = Some(r.last_used_at.clone());
    r.rested_at = None;
    if me.is_some() {
        r.last_used_by = me;
    }
    save(&r);
}

/// The tab was put to rest, or woken.
pub fn mark_rested(target_id: &str, resting: bool) {
    if let Some(mut r) = load_tab(target_id) {
        r.rested_at = resting.then(iso_now);
        save(&r);
    }
}

/// `focus --raise` showed this tab to the person.
pub fn mark_raised(target_id: &str) {
    if let Some(mut r) = load_tab(target_id) {
        r.raised_at = Some(iso_now());
        save(&r);
    }
}

/// How long since its last command.
fn idle_for(r: &TabRecord, now: u64) -> u64 {
    now.saturating_sub(parse_iso_ms(&r.last_used_at).unwrap_or(0))
}

/// May an idle tab be put to rest? Only one this CLI opened, and that its user's CLI will wake.
pub fn restable(r: &TabRecord, idle_ms: u64, now: u64) -> bool {
    r.opened && r.rested_at.is_none() && r.wakes_at.as_deref() == Some(r.last_used_at.as_str()) && idle_for(r, now) >= idle_ms
}

pub fn delete_tab(target_id: &str) {
    let _ = fs::remove_file(file(target_id));
}

/// Records for the Chrome THIS command drives.
pub fn list_tab_records() -> Vec<TabRecord> {
    let Ok(rd) = fs::read_dir(dir()) else { return vec![] };
    let ctx = active_context_name();
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
        .filter_map(|v| TabRecord::from_json(&v))
        .filter(|r| r.context == ctx)
        .collect()
}

/// "2h", "30m", "1d", "90s" or plain minutes → milliseconds.
pub fn parse_duration(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let bad = || format!("not a duration: \"{s}\" (use e.g. 30m, 2h, 1d)");
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().map_err(|_| bad())?;
    let mul = match unit.trim().to_ascii_lowercase().as_str() {
        "s" => 1e3,
        "" | "m" => 60e3,
        "h" => 3600e3,
        "d" => 86400e3,
        _ => return Err(bad()),
    };
    Ok((n * mul) as u64)
}

pub fn ago(iso: Option<&str>, now: u64) -> String {
    let Some(ms) = iso.and_then(parse_iso_ms) else { return "?".into() };
    let m = ((now.saturating_sub(ms)) as f64 / 60e3).round() as u64;
    if m < 60 {
        return format!("{m}m");
    }
    let h = (m as f64 / 60.0).round() as u64;
    if h < 48 {
        return format!("{h}h");
    }
    format!("{}d", (h as f64 / 24.0).round() as u64)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Verdict {
    Close,
    Keep,
    Ask,
}

/// The CLI's reading of one open tab, for `gc --unused` (core/tabs.ts judge).
pub fn judge(rec: Option<&TabRecord>, idle_ms: u64, now: u64) -> (Verdict, String) {
    let Some(r) = rec else {
        return (Verdict::Ask, "no record of who opened it (opened by hand, or before this CLI kept records)".into());
    };
    let idle = idle_for(r, now);
    let last_user = r.last_used_by.as_ref().or(r.opened_by.as_ref());
    let used = ago(Some(&r.last_used_at), now);
    if agent_running(last_user) == Some(true) {
        return (Verdict::Keep, format!("used {used} ago by an agent that is still running"));
    }
    if agent_running(r.opened_by.as_ref()) == Some(true) {
        return (Verdict::Keep, "its opener is still running".into());
    }
    if idle < idle_ms {
        return (Verdict::Keep, format!("used {used} ago"));
    }
    if !r.opened {
        return (Verdict::Ask, format!("found open, not opened by this CLI; last used {used} ago"));
    }
    if agent_running(r.opened_by.as_ref()).is_none() {
        return (Verdict::Ask, format!("opened {} ago by an unknown agent; idle {used}", ago(r.opened_at.as_deref(), now)));
    }
    if r.raised_at.is_some() {
        return (Verdict::Ask, format!("was brought to the front for the person; idle {used}"));
    }
    (Verdict::Close, format!("opened by an agent that has ended; idle {used}"))
}

pub fn now() -> u64 {
    now_ms()
}
