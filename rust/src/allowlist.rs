// The site allowlist (core/allowlist.ts): which sites this Chrome may load, and
// on which an agent may act (`interact`) or only read (`read`).

use crate::store::broker_state_path;
use crate::util::{env, R};
use serde_json::Value;
use std::fs;

#[derive(Clone, Debug)]
pub struct SiteEntry {
    pub site: String,
    pub interact: bool,
    pub screenshot: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Allowlist {
    pub file: String,
    pub sites: Vec<SiteEntry>,
    pub error: Option<String>,
}

pub struct Decision {
    pub allowed: bool,
    pub mode: Option<&'static str>,
    pub site: String,
    pub screenshot: bool,
    pub why: String,
}

/// The directory, or None when the allowlist is off.
pub fn allowlist_dir() -> Option<String> {
    let v = env("BROWSER_AUTOMATION_ALLOWLIST")?;
    let t = v.trim();
    if t.is_empty() {
        return None;
    }
    Some(crate::util::ps(&crate::util::resolve_path(t)))
}

pub fn allowlist_file(dir: &str, context: Option<&str>) -> String {
    crate::util::ps(&std::path::Path::new(dir).join(format!("{}.json", context.unwrap_or("default"))))
}

fn parse(file: &str, text: &str) -> Allowlist {
    let err = |e: String| Allowlist { file: file.into(), sites: vec![], error: Some(e) };
    let raw: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return err(format!("not valid JSON: {e}")),
    };
    let Some(list) = raw.get("sites").and_then(|s| s.as_array()) else { return err("it has no \"sites\" list".into()) };
    let mut sites = vec![];
    for (i, s) in list.iter().enumerate() {
        let site = s.get("site").and_then(|x| x.as_str()).map(|x| x.trim()).unwrap_or("");
        if site.is_empty() {
            return err(format!("sites[{i}] has no \"site\""));
        }
        let mode = s.get("mode").cloned().unwrap_or(Value::Null);
        let interact = match mode.as_str() {
            Some("read") => false,
            Some("interact") => true,
            _ => return err(format!("sites[{i}] (\"{site}\") has mode {}: use \"read\" or \"interact\"", js_json(&mode))),
        };
        let shot = s.get("screenshot");
        if let Some(v) = shot {
            if !v.is_boolean() {
                return err(format!("sites[{i}] (\"{site}\") has screenshot {}: use true or false", v));
            }
        }
        sites.push(SiteEntry {
            site: site.to_lowercase(),
            interact,
            screenshot: shot.and_then(|v| v.as_bool()) != Some(false),
            reason: s.get("reason").and_then(|x| x.as_str()).map(String::from),
        });
    }
    Allowlist { file: file.into(), sites, error: None }
}

fn js_json(v: &Value) -> String {
    if v.is_null() {
        "undefined".into()
    } else {
        v.to_string()
    }
}

pub fn load_allowlist(dir: &str, context: Option<&str>) -> Allowlist {
    let whose = match context {
        Some(c) => format!("context \"{c}\""),
        None => "your own automation Chrome".into(),
    };
    load_allowlist_file(&allowlist_file(dir, context), &whose)
}

pub fn load_allowlist_file(file: &str, whose: &str) -> Allowlist {
    match fs::read_to_string(file) {
        Ok(t) => parse(file, &t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Allowlist {
            file: file.into(),
            sites: vec![],
            error: Some(format!("there is no allowlist file for {whose} at {file}")),
        },
        Err(e) => Allowlist { file: file.into(), sites: vec![], error: Some(format!("it could not be read: {e}")) },
    }
}

/// scheme (with ':') and lowercase hostname, as `new URL()` gives them for the cases that matter here.
pub fn url_parts(url: &str) -> Option<(String, String)> {
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    let mut ch = scheme.chars();
    if !ch.next()?.is_ascii_alphabetic() || !ch.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let scheme = scheme.to_lowercase();
    let rest = &url[colon + 1..];
    let special = matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp" | "file");
    if !special {
        return Some((format!("{scheme}:"), String::new()));
    }
    let rest = rest.trim_start_matches(['/', '\\']);
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let auth = &rest[..end];
    let host_port = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().unwrap_or("").to_string() + "]"
    } else {
        host_port.split(':').next().unwrap_or("").to_string()
    };
    if host.is_empty() && scheme != "file" {
        return None;
    }
    Some((format!("{scheme}:"), host.to_lowercase()))
}

fn matches(pattern: &str, host: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(rest) = pattern.strip_prefix("*.") {
        return host.ends_with(&pattern[1..]) && host.len() > rest.len() + 1;
    }
    host == pattern
}

/// May this Chrome load `url`, and if so, may an agent act on it?
pub fn decide(url: &str, list: &Allowlist) -> Decision {
    let no = |site: String, why: String| Decision { allowed: false, mode: None, site, screenshot: false, why };
    let Some((proto, hostname)) = url_parts(url) else { return no(url.into(), format!("\"{url}\" is not a URL")) };
    if ["about:", "data:", "blob:", "chrome-error:"].contains(&proto.as_str()) {
        return Decision { allowed: true, mode: Some("interact"), site: proto, screenshot: true, why: "no network origin".into() };
    }
    if let Some(e) = &list.error {
        return no(proto, format!("the allowlist {} cannot be used: {e}", list.file));
    }
    let site = match proto.as_str() {
        "file:" => "file:".to_string(),
        "http:" | "https:" => hostname.trim_start_matches('[').trim_end_matches(']').to_string(),
        _ => return no(proto.clone(), format!("{proto} pages are not allowed (only http, https and file can be listed)")),
    };
    let hit = list
        .sites
        .iter()
        .find(|s| if s.site == "file:" { site == "file:" } else { site != "file:" && matches(&s.site, &site) });
    match hit {
        None => no(site.clone(), format!("{site} is not on the allowlist ({})", list.file)),
        Some(h) => {
            let mode = if h.interact { "interact" } else { "read" };
            Decision {
                allowed: true,
                mode: Some(mode),
                site,
                screenshot: h.screenshot,
                why: h.reason.clone().unwrap_or_else(|| format!("listed as {mode}")),
            }
        }
    }
}

/// The list file the RUNNING broker for this Chrome enforces:
/// Some(Some(path)), Some(None) when it runs with none, None when no broker runs.
pub fn enforced_by_broker() -> Option<Option<String>> {
    let st: Value = serde_json::from_str(&fs::read_to_string(broker_state_path()).ok()?).ok()?;
    if let Some(pid) = st.get("brokerPid").and_then(|p| p.as_i64()) {
        if !crate::util::alive(pid) {
            return None;
        }
    }
    Some(st.get("allowlist").and_then(|a| a.as_str()).map(String::from))
}

pub fn active_allowlist() -> Option<Allowlist> {
    if let Some(Some(file)) = enforced_by_broker() {
        return Some(load_allowlist_file(&file, "the Chrome in use"));
    }
    let dir = allowlist_dir()?;
    Some(load_allowlist(&dir, env("BROWSER_AUTOMATION_CONTEXT").as_deref()))
}

pub fn assert_may_act(command: &str, url: Option<&str>) -> R<()> {
    let Some(list) = active_allowlist() else { return Ok(()) };
    let d = decide(url.filter(|u| !u.is_empty()).unwrap_or("about:blank"), &list);
    if !d.allowed {
        return Err(format!("{command} refused: {}", d.why));
    }
    if d.mode != Some("interact") {
        return Err(format!(
            "{command} refused: {} is listed as read-only in {}. Use read, snapshot or screenshot there, or change its entry to \"interact\" in the allowlist (by review).",
            d.site, list.file
        ));
    }
    Ok(())
}

pub fn assert_may_screenshot(url: Option<&str>) -> R<()> {
    let Some(list) = active_allowlist() else { return Ok(()) };
    let d = decide(url.filter(|u| !u.is_empty()).unwrap_or("about:blank"), &list);
    if !d.allowed {
        return Err(format!("screenshot refused: {}", d.why));
    }
    if !d.screenshot {
        return Err(format!(
            "screenshot refused: {} is listed with \"screenshot\": false in {}, because a screenshot is pixels and credential masking works on text. Read the page with read or snapshot instead.",
            d.site, list.file
        ));
    }
    Ok(())
}

pub fn assert_may_load(url: &str) -> R<()> {
    let Some(list) = active_allowlist() else { return Ok(()) };
    let d = decide(url, &list);
    if !d.allowed {
        return Err(format!("refused to open {url}: {}", d.why));
    }
    Ok(())
}
