// Which Chrome is this command for (core/context-select.ts), and making a new
// login context's profile (core/profile-clone.ts) and starting its Chrome
// (core/context-launch.ts).

use crate::store::{
    context_profile_dir, default_session_name, list_contexts, load_context, load_session, save_context, valid_context_name, ContextRecord,
};
use crate::util::{env, pid, ps, set_env, R};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

const SESSIONLESS: &[&str] = &["list", "ls", "launch", "broker", "doctor", "port", "profile", "context", "gc", "prune"];
const CREATES: &[&str] = &["new", "goto", "launch"];

#[derive(Clone, Copy, PartialEq)]
pub enum Seed {
    Extensions,
    Full,
    Empty,
}

fn take_context_flag(argv: &[String]) -> R<(Vec<String>, Option<String>, Option<Seed>)> {
    let mut out = vec![];
    let (mut name, mut seed) = (None, None);
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if a == "--" {
            out.extend_from_slice(&argv[i..]);
            break;
        }
        if a == "--context" {
            match argv.get(i + 1) {
                Some(v) if !v.starts_with('-') => name = Some(v.clone()),
                _ => return Err("--context needs a name, e.g. --context cloudflare-2".into()),
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--context=") {
            name = Some(v.to_string());
            i += 1;
            continue;
        }
        if a == "--empty-profile" || a == "--full-copy" {
            let m = if a == "--empty-profile" { Seed::Empty } else { Seed::Full };
            if seed.is_some() && seed != Some(m) {
                return Err("--empty-profile and --full-copy contradict each other".into());
            }
            seed = Some(m);
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    Ok((out, name, seed))
}

fn session_of(argv: &[String]) -> Option<String> {
    let mut session = None;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        if a == "--" {
            break;
        }
        if ["-m", "--match", "-t", "--target", "-F", "--frame"].contains(&a)
            || a.starts_with("--match=")
            || a.starts_with("--target=")
            || a.starts_with("--frame=")
        {
            return None;
        }
        if a == "-s" || a == "--session" {
            session = argv.get(i + 1).cloned();
        } else if let Some(v) = a.strip_prefix("--session=") {
            session = Some(v.to_string());
        }
        i += 1;
    }
    Some(session.filter(|s| !s.is_empty()).unwrap_or_else(default_session_name))
}

fn seed_flag(s: Seed) -> &'static str {
    if s == Seed::Empty {
        "empty-profile"
    } else {
        "full-copy"
    }
}

/// Work out the context, register it if this command may create one, set
/// BROWSER_AUTOMATION_CONTEXT, and return argv without the flag. Err = ContextError.
pub fn select_context(sub: &str, raw: &[String]) -> R<Vec<String>> {
    let (argv, flag, seed) = take_context_flag(raw)?;
    let session = if SESSIONLESS.contains(&sub) { None } else { session_of(&argv) };
    let st = session.as_deref().and_then(load_session);
    if let (Some(f), Some(s)) = (&flag, &st) {
        if s.context.as_ref() != Some(f) {
            let owner = match &s.context {
                Some(c) => format!("context \"{c}\""),
                None => "your own Chrome".into(),
            };
            return Err(format!(
                "session \"{}\" belongs to {owner}, not \"{f}\" — use another session name (-s), or forget this one first: browser-automation close -s {}",
                s.name, s.name
            ));
        }
    }
    let name = flag.or_else(|| st.as_ref().and_then(|s| s.context.clone())).or_else(|| if st.is_some() { None } else { env("BAC_CONTEXT") });
    let Some(name) = name else {
        if let Some(s) = seed {
            return Err(format!("--{} is for a NEW login context: use it with --context <name>", seed_flag(s)));
        }
        set_env("BROWSER_AUTOMATION_CONTEXT", None);
        return Ok(argv);
    };
    if !valid_context_name(&name) {
        return Err(format!("invalid context name \"{name}\": letters, digits, '.', '_' or '-' (max 64), starting with a letter or digit"));
    }
    if load_context(&name).is_none() {
        if !CREATES.contains(&sub) {
            return Err(format!("no context named \"{name}\" — open one with: browser-automation new -s <session> --context {name} <url>"));
        }
        let records = list_contexts();
        let port = allocate_context_port(&records.iter().map(|r| r.port).collect::<Vec<_>>())?;
        let profile_dir = ps(&context_profile_dir(&name));
        let (color, argb) = next_color(&records);
        set_env("BROWSER_AUTOMATION_CONTEXT", None);
        let from = crate::launch::resolve_profile().0;
        let mode = match seed {
            Some(s) => s,
            None => seed_from_env()?.unwrap_or(Seed::Extensions),
        };
        crate::out::write_err(&format!("{}\n", seed_note(mode, &name, &from, color)));
        if let Err(e) = seed_profile(&from, &profile_dir, mode).and_then(|_| personalize_profile(&profile_dir, &name, argb)) {
            return Err(format!("could not set up the profile for context \"{name}\": {e} — nothing was kept; run it again, or pass --empty-profile"));
        }
        save_context(&ContextRecord::new(&name, port, &profile_dir, Some(color)))?;
    } else if let Some(s) = seed {
        crate::out::write_err(&format!("Context \"{name}\" already exists, so --{} does nothing; its profile is left as it is.\n", seed_flag(s)));
    }
    set_env("BROWSER_AUTOMATION_CONTEXT", Some(&name));
    Ok(argv)
}

fn seed_from_env() -> R<Option<Seed>> {
    match env("BAC_CONTEXT_SEED").as_deref() {
        None => Ok(None),
        Some("empty") => Ok(Some(Seed::Empty)),
        Some("extensions") => Ok(Some(Seed::Extensions)),
        Some("full") => Ok(Some(Seed::Full)),
        Some(v) => Err(format!("BAC_CONTEXT_SEED={v}: use empty, extensions or full")),
    }
}

fn seed_note(m: Seed, name: &str, from: &str, color: &str) -> String {
    match m {
        Seed::Extensions => format!("Context \"{name}\" (a {color} window): copying the EXTENSIONS of the automation profile ({from}) — a password manager stays signed in — but no site logins, cookies or history, and not signed in to Chrome. (--full-copy takes the logins too; --empty-profile takes nothing.)"),
        Seed::Full => format!("Context \"{name}\" (a {color} window): a FULL copy of the automation profile ({from}), caches left out — every login and cookie comes along, including Chrome's own Google sign-in, which may then be the default Google account there. Sign out of any account this context is not for."),
        Seed::Empty => format!("Context \"{name}\" (a {color} window): an empty profile — no extensions, no logins."),
    }
}

pub const CONTEXT_COLORS: &[(&str, u32)] = &[
    ("purple", 0xff7b1fa2),
    ("teal", 0xff00897b),
    ("orange", 0xffef6c00),
    ("blue", 0xff1565c0),
    ("rose", 0xffc2185b),
    ("green", 0xff2e7d32),
    ("brown", 0xff6d4c41),
    ("indigo", 0xff3949ab),
];

fn next_color(records: &[ContextRecord]) -> (&'static str, u32) {
    let used: Vec<_> = records.iter().filter_map(|r| r.color.clone()).collect();
    *CONTEXT_COLORS
        .iter()
        .find(|c| !used.iter().any(|u| u == c.0))
        .unwrap_or(&CONTEXT_COLORS[records.len() % CONTEXT_COLORS.len()])
}

fn allocate_context_port(taken: &[u16]) -> R<u16> {
    let first = 9223 + 1100;
    for p in first..first + 800 {
        if taken.contains(&p) {
            continue;
        }
        if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return Ok(p);
        }
    }
    Err(format!("no free port for a new context in {first}-{}", first + 799))
}

// ── Profile seeding (core/profile-clone.ts) ────────────────────────────────

const TOP: &[&str] = &["Local State", "First Run", "Default"];
const CACHES: &[&str] = &[
    "Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache", "GraphiteDawnCache", "GrShaderCache", "ShaderCache",
    "GPUPersistentCache", "Shared Dictionary", "Crashpad", "BrowserMetrics", "DeferredBrowserMetrics", "component_crx_cache",
    "extensions_crx_cache", "optimization_guide_model_store", "OptGuideOnDeviceModel", "OptGuideOnDeviceClassifierModel",
    "OnDeviceHeadSuggestModel",
];
const SITE_DATA: &[&str] = &[
    "Cookies", "Cookies-journal", "Login Data", "Login Data-journal", "Login Data For Account", "Login Data For Account-journal",
    "Account Web Data", "Account Web Data-journal", "Web Data", "Web Data-journal", "Local Storage", "Session Storage", "IndexedDB",
    "WebStorage", "Storage", "File System", "blob_storage", "Sessions", "Sessions_Encrypted", "History", "History-journal", "Top Sites",
    "Top Sites-journal", "Visited Links", "Favicons", "Favicons-journal", "Shortcuts", "Shortcuts-journal", "Network Action Predictor",
    "Network Action Predictor-journal", "Trust Tokens", "Trust Tokens-journal", "Reporting and NEL", "Reporting and NEL-journal",
    "Network Persistent State", "DIPS", "DIPS-wal", "Sync Data", "Device Bound Sessions", "Device Bound Sessions-journal",
    "passkey_enclave_state", "Service Worker/CacheStorage", "Network/Cookies", "Network/Cookies-journal", "Network/Network Persistent State",
    "Network/Reporting and NEL", "Network/Reporting and NEL-journal", "Network/Trust Tokens", "Network/Trust Tokens-journal",
    "Network/Device Bound Sessions", "Network/Device Bound Sessions-journal", "Network/SCT Auditing Pending Reports",
];

fn keep(rel: &[String], mode: Seed) -> bool {
    if rel.is_empty() {
        return true;
    }
    if !TOP.contains(&rel[0].as_str()) {
        return false;
    }
    let name = rel.last().unwrap().as_str();
    if CACHES.contains(&name) || name.starts_with("Singleton") || ["LOCK", "RunningChromeVersion", "DevToolsActivePort"].contains(&name) {
        return false;
    }
    if mode == Seed::Extensions && rel[0] == "Default" && SITE_DATA.contains(&rel[1..].join("/").as_str()) {
        return false;
    }
    true
}

fn copy_tree(src: &Path, dst: &Path, rel: &mut Vec<String>, mode: Seed) -> R<()> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let rd = match fs::read_dir(src) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        rel.push(name.clone());
        if keep(rel, mode) {
            let (s, d) = (src.join(&name), dst.join(&name));
            let r = match ent.file_type() {
                Ok(t) if t.is_dir() => copy_tree(&s, &d, rel, mode),
                #[cfg(unix)]
                Ok(t) if t.is_symlink() => fs::read_link(&s).and_then(|l| std::os::unix::fs::symlink(l, &d)).map_err(|e| e.to_string()),
                Ok(t) if t.is_file() => fs::copy(&s, &d).map(|_| ()).map_err(|e| e.to_string()),
                _ => Ok(()),
            };
            if let Err(e) = r {
                if !e.contains("No such file") {
                    rel.pop();
                    return Err(e);
                }
            }
        }
        rel.pop();
    }
    Ok(())
}

fn read_json(p: &Path) -> Map<String, Value> {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn write_json(p: &Path, v: &Map<String, Value>) -> R<()> {
    let tmp = format!("{}.{}.tmp", p.to_string_lossy(), pid());
    fs::write(&tmp, Value::Object(v.clone()).to_string()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, p).map_err(|e| e.to_string())
}

fn obj<'a>(m: &'a mut Map<String, Value>, k: &str) -> &'a mut Map<String, Value> {
    if !m.get(k).map(|v| v.is_object()).unwrap_or(false) {
        m.insert(k.into(), json!({}));
    }
    m.get_mut(k).unwrap().as_object_mut().unwrap()
}

fn sign_out_of_chrome(root: &Path) -> R<()> {
    let pp = root.join("Default").join("Preferences");
    let mut prefs = read_json(&pp);
    for k in ["account_info", "google", "signin", "sync", "gaia_cookie", "account_tracker_service_last_update"] {
        prefs.remove(k);
    }
    write_json(&pp, &prefs)?;
    let sp = root.join("Local State");
    if sp.exists() {
        let mut state = read_json(&sp);
        if let Some(cache) = state.get_mut("profile").and_then(|p| p.get_mut("info_cache")).and_then(|c| c.get_mut("Default")).and_then(|d| d.as_object_mut()) {
            for k in ["gaia_id", "gaia_name", "gaia_given_name", "user_name", "hosted_domain", "gaia_picture_file_name", "last_downloaded_gaia_picture_url_with_size", "is_consented_primary_account"] {
                cache.remove(k);
            }
            write_json(&sp, &state)?;
        }
    }
    Ok(())
}

pub fn seed_profile(from: &str, to: &str, mode: Seed) -> R<()> {
    let (from, to) = (Path::new(from), Path::new(to));
    if to.exists() && fs::read_dir(to).map(|mut r| r.next().is_some()).unwrap_or(false) {
        return Err(format!("{} is not empty; only a new context is seeded", to.display()));
    }
    if mode == Seed::Empty || !from.join("Default").exists() {
        return fs::create_dir_all(to.join("Default")).map_err(|e| e.to_string());
    }
    let r = (|| {
        copy_tree(from, to, &mut vec![], mode)?;
        if mode == Seed::Extensions {
            sign_out_of_chrome(to)?;
        }
        let pp = to.join("Default").join("Preferences");
        let mut prefs = read_json(&pp);
        let p = obj(&mut prefs, "profile");
        p.insert("exit_type".into(), json!("Normal"));
        p.insert("exited_cleanly".into(), json!(true));
        write_json(&pp, &prefs)
    })();
    if r.is_err() {
        let _ = fs::remove_dir_all(to);
    }
    r
}

pub fn personalize_profile(root: &str, name: &str, argb: u32) -> R<()> {
    let root = Path::new(root);
    fs::create_dir_all(root.join("Default")).map_err(|e| e.to_string())?;
    let pp = root.join("Default").join("Preferences");
    let mut prefs = read_json(&pp);
    obj(&mut prefs, "profile").insert("name".into(), json!(name));
    let theme = obj(obj(&mut prefs, "browser"), "theme");
    theme.insert("user_color2".into(), json!(argb as i32));
    theme.insert("color_variant2".into(), json!(3));
    obj(obj(&mut prefs, "extensions"), "theme").insert("id".into(), json!("user_color_theme_id"));
    write_json(&pp, &prefs)?;
    let sp = root.join("Local State");
    let mut state = read_json(&sp);
    let d = obj(obj(obj(&mut state, "profile"), "info_cache"), "Default");
    d.insert("name".into(), json!(name));
    d.insert("is_using_default_name".into(), json!(false));
    write_json(&sp, &state)
}

// ── Starting Chrome on demand (core/context-launch.ts) ─────────────────────

/// When `new`/`goto` finds no Chrome, start it: a context's, or the user's own.
///
/// The user's own only when nothing at all listens on the socket. A Chrome that is busy or hung
/// still has its broker listening, and `launch` replaces a hung one, closing every session's tabs:
/// that stays a decision for whoever runs `launch`.
pub fn ensure_chrome() -> R<()> {
    let Some(ctx) = crate::store::active_context() else {
        if !crate::store::uses_pipe() || !crate::cdp::nothing_listens() {
            return Ok(());
        }
        crate::out::info("Chrome was not running, so it is being started. Logins are kept; tabs from before are gone.");
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let ok = std::process::Command::new(exe).arg("launch").status().map(|s| s.success()).unwrap_or(false);
        return if ok { Ok(()) } else { Err("could not start Chrome (the reason is above) — try: browser-automation launch".into()) };
    };
    if crate::launch::pipe_up(1500) {
        return Ok(());
    }
    crate::out::info(&format!(
        "Starting the Chrome for context \"{}\": its own window and profile. Whatever you sign in to or install there is kept.",
        ctx.name
    ));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let ok = std::process::Command::new(exe).args(["launch", "--context", &ctx.name]).status().map(|s| s.success()).unwrap_or(false);
    if !ok || !crate::launch::pipe_up(1500) {
        return Err(format!("could not start the Chrome for context \"{}\" — try: browser-automation launch --context {}", ctx.name, ctx.name));
    }
    Ok(())
}

pub fn personalize_if_needed() {
    let Some(mut ctx) = crate::store::active_context() else { return };
    if ctx.color.is_some() || crate::launch::pipe_up(1500) {
        return;
    }
    let used: Vec<_> = list_contexts().into_iter().filter_map(|r| r.color).collect();
    let (name, argb) = *CONTEXT_COLORS.iter().find(|c| !used.iter().any(|u| u == c.0)).unwrap_or(&CONTEXT_COLORS[0]);
    let _ = personalize_profile(&ctx.profile_dir, &ctx.name, argb);
    ctx.color = Some(name.into());
    let _ = save_context(&ctx);
    crate::out::info(&format!("Context \"{}\": its window is {name} from now on, and its profile is named \"{}\".", ctx.name, ctx.name));
}
