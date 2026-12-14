// What persists between invocations: session bookmarks (core/session.ts), login
// context records (core/context-store.ts), and where this user's Chrome is
// reached: the per-user port and the broker's directory and socket (core/cdp.ts).

use crate::util::{env, home_dir, ps, R};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

// ── Sessions ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct SessionState {
    pub name: String,
    pub target_id: String,
    pub url: Option<String>,
    pub created_at: String,
    pub context: Option<String>,
    /// The file as read, so `list --json` prints it in its own key order.
    pub raw: Option<Value>,
}

impl SessionState {
    pub fn to_json(&self) -> Value {
        if let Some(r) = &self.raw {
            return r.clone();
        }
        let mut m = Map::new();
        m.insert("name".into(), json!(self.name));
        m.insert("targetId".into(), json!(self.target_id));
        if let Some(u) = &self.url {
            m.insert("url".into(), json!(u));
        }
        m.insert("createdAt".into(), json!(self.created_at));
        if let Some(c) = &self.context {
            m.insert("context".into(), json!(c));
        }
        Value::Object(m)
    }
    fn from_json(v: &Value) -> Option<SessionState> {
        Some(SessionState {
            name: v.get("name")?.as_str()?.to_string(),
            target_id: v.get("targetId")?.as_str()?.to_string(),
            url: v.get("url").and_then(|u| u.as_str()).map(String::from),
            created_at: v.get("createdAt").and_then(|u| u.as_str()).unwrap_or("").to_string(),
            context: v.get("context").and_then(|u| u.as_str()).map(String::from),
            raw: Some(v.clone()),
        })
    }
}

fn sessions_dir() -> PathBuf {
    home_dir().join(".browser-automation").join("sessions")
}

/// encodeURIComponent
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn session_file(name: &str) -> PathBuf {
    sessions_dir().join(format!("{}.json", encode_uri_component(name)))
}

pub fn default_session_name() -> String {
    env("BAC_SESSION").unwrap_or_else(|| "default".into())
}

pub fn save_session(s: &SessionState) {
    let _ = fs::create_dir_all(sessions_dir());
    let _ = fs::write(session_file(&s.name), serde_json::to_string_pretty(&s.to_json()).unwrap_or_default());
}

pub fn load_session(name: &str) -> Option<SessionState> {
    let text = fs::read_to_string(session_file(name)).ok()?;
    SessionState::from_json(&serde_json::from_str(&text).ok()?)
}

pub fn delete_session(name: &str) {
    let _ = fs::remove_file(session_file(name));
}

pub fn list_all_sessions() -> Vec<SessionState> {
    let Ok(rd) = fs::read_dir(sessions_dir()) else { return vec![] };
    let mut names: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "json").unwrap_or(false)).collect();
    names.sort();
    names
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
        .filter_map(|v| SessionState::from_json(&v))
        .collect()
}

/// The sessions whose tab is in the Chrome THIS command drives.
pub fn list_sessions() -> Vec<SessionState> {
    let ctx = active_context_name();
    list_all_sessions().into_iter().filter(|s| s.context == ctx).collect()
}

// ── Login contexts ─────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct ContextRecord {
    pub name: String,
    pub port: u16,
    pub profile_dir: String,
    pub color: Option<String>,
    pub guarded: bool,
    pub created_at: String,
    raw: Map<String, Value>,
}

impl ContextRecord {
    pub fn new(name: &str, port: u16, profile_dir: &str, color: Option<&str>) -> Self {
        ContextRecord {
            name: name.into(),
            port,
            profile_dir: profile_dir.into(),
            color: color.map(String::from),
            guarded: false,
            created_at: crate::util::iso_now(),
            raw: Map::new(),
        }
    }
    fn to_json(&self) -> Value {
        let mut m = self.raw.clone();
        m.insert("name".into(), json!(self.name));
        m.insert("port".into(), json!(self.port));
        m.insert("profileDir".into(), json!(self.profile_dir));
        if let Some(c) = &self.color {
            m.insert("color".into(), json!(c));
        }
        if self.guarded {
            m.insert("guarded".into(), json!(true));
        }
        m.insert("createdAt".into(), json!(self.created_at));
        Value::Object(m)
    }
}

pub fn contexts_dir() -> PathBuf {
    home_dir().join(".browser-automation").join("contexts")
}

pub fn context_profile_dir(name: &str) -> PathBuf {
    contexts_dir().join(name).join("chrome-profile")
}

pub fn valid_context_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
}

pub fn load_context(name: &str) -> Option<ContextRecord> {
    if !valid_context_name(name) {
        return None;
    }
    let text = fs::read_to_string(contexts_dir().join(format!("{name}.json"))).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let m = v.as_object()?.clone();
    // A record without a port is not a separate-Chrome context (see context-store.ts).
    let port = m.get("port")?.as_u64()? as u16;
    let profile_dir = m.get("profileDir")?.as_str()?.to_string();
    Some(ContextRecord {
        name: m.get("name").and_then(|x| x.as_str()).unwrap_or(name).to_string(),
        port,
        profile_dir,
        color: m.get("color").and_then(|x| x.as_str()).map(String::from),
        guarded: m.get("guarded").and_then(|x| x.as_bool()).unwrap_or(false),
        created_at: m.get("createdAt").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        raw: m,
    })
}

pub fn save_context(r: &ContextRecord) -> R<()> {
    fs::create_dir_all(contexts_dir()).map_err(|e| e.to_string())?;
    let file = contexts_dir().join(format!("{}.json", r.name));
    let tmp = contexts_dir().join(format!("{}.json.{}.tmp", r.name, crate::util::pid()));
    fs::write(&tmp, serde_json::to_string_pretty(&r.to_json()).unwrap_or_default()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &file).map_err(|e| e.to_string())
}

pub fn remove_context(name: &str) {
    let _ = fs::remove_file(contexts_dir().join(format!("{name}.json")));
}

pub fn list_contexts() -> Vec<ContextRecord> {
    let Ok(rd) = fs::read_dir(contexts_dir()) else { return vec![] };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|f| f.strip_suffix(".json").map(String::from))
        .collect();
    names.sort();
    names.iter().filter_map(|n| load_context(n)).collect()
}

/// The context this process is driving, as set by the entry point. None = the user's own Chrome.
pub fn active_context_name() -> Option<String> {
    env("BROWSER_AUTOMATION_CONTEXT")
}

pub fn active_context() -> Option<ContextRecord> {
    active_context_name().and_then(|n| load_context(&n))
}

/// Why the active context's Chrome may not start as asked, or None when it may.
pub fn guarded_start_refusal(allowlist_dir: Option<&str>) -> Option<String> {
    let ctx = active_context()?;
    if !ctx.guarded {
        return None;
    }
    if allowlist_dir.is_none() {
        return Some(format!(
            "context \"{}\" is guarded, so its Chrome starts only with a site allowlist, and BROWSER_AUTOMATION_ALLOWLIST is not set here. Start it from the project that sets it.",
            ctx.name
        ));
    }
    None
}

// ── Where the browser is ───────────────────────────────────────────────────

const BASE_PORT: u32 = 9223;
#[cfg(target_os = "macos")]
const FIRST_HUMAN_UID: u32 = 501;
#[cfg(not(target_os = "macos"))]
const FIRST_HUMAN_UID: u32 = 1000;

/// The CDP port for THIS user (see cdp.ts for why it is per-user).
pub fn cdp_port() -> u16 {
    if let Some(ctx) = active_context() {
        return ctx.port;
    }
    if let Some(p) = env("BROWSER_AUTOMATION_PORT").and_then(|v| v.parse::<u32>().ok()) {
        if p > 0 && p < 65536 {
            return p as u16;
        }
    }
    #[cfg(unix)]
    let uid = crate::util::uid();
    #[cfg(not(unix))]
    let uid = FIRST_HUMAN_UID;
    let offset = uid as i64 - FIRST_HUMAN_UID as i64;
    if !(0..=499).contains(&offset) {
        return (BASE_PORT + 500 + (uid % 500)) as u16;
    }
    (BASE_PORT as i64 + offset) as u16
}

pub fn cdp_host() -> String {
    if active_context().is_some() {
        return format!("http://localhost:{}", cdp_port());
    }
    env("BROWSER_AUTOMATION_CDP").unwrap_or_else(|| format!("http://localhost:{}", cdp_port()))
}

/// Pipe (the default) or port (only with BROWSER_AUTOMATION_CDP).
pub fn uses_pipe() -> bool {
    if active_context().is_some() {
        return true;
    }
    env("BROWSER_AUTOMATION_CDP").is_none()
}

fn base_dir() -> PathBuf {
    env("BROWSER_AUTOMATION_HOME").map(PathBuf::from).unwrap_or_else(|| home_dir().join(".browser-automation"))
}

pub fn broker_dir() -> PathBuf {
    match active_context() {
        Some(ctx) => contexts_dir().join(ctx.name),
        None => base_dir(),
    }
}

pub fn broker_state_path() -> PathBuf {
    broker_dir().join("broker.json")
}

pub fn socket_path() -> String {
    if let Some(s) = env("BROWSER_AUTOMATION_SOCKET") {
        if active_context().is_none() {
            return s;
        }
    }
    let dir = broker_dir();
    if cfg!(windows) {
        if let Ok(t) = fs::read_to_string(dir.join("broker.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                if let Some(s) = v.get("socket").and_then(|s| s.as_str()) {
                    if s.starts_with(r"\\.\pipe\") {
                        return s.to_string();
                    }
                }
            }
        }
        return r"\\.\pipe\browser-automation-not-running".into();
    }
    let p = dir.join("cdp.sock");
    let ps_ = ps(&p);
    if ps_.len() <= 100 {
        return ps_;
    }
    ps(&base_dir().join("sockets").join(format!("{}.sock", &sha256_hex(ps(&dir).as_bytes())[..16])))
}

pub fn endpoint_label() -> String {
    if uses_pipe() {
        format!("the browser behind {}", socket_path())
    } else {
        cdp_host()
    }
}

/// Broker state, as written by whichever broker serves this Chrome.
pub fn broker_state() -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(broker_state_path()).ok()?).ok()
}

/// SHA-256, only for the short socket name of a long context directory.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
