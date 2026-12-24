// "Which tab?" (core/resolve.ts, core/target.ts): -t > -m > -s, plus -F for OOPIFs.

use crate::allowlist::{active_allowlist, assert_may_act, assert_may_screenshot, decide};
use crate::cdp::{create_tab, list_page_targets, list_targets, target_ws_url, Target};
use crate::store::{default_session_name, load_session, save_session, SessionState};
use crate::tabs::{record_opened, record_used};
use crate::tidy::{wake, wake_all};
use crate::util::{iso_now, take, R};

#[derive(Default, Clone)]
pub struct TargetOpts {
    pub session: Option<String>,
    pub r#match: Option<String>,
    pub target: Option<String>,
    pub first: bool,
    pub frame: Option<String>,
}

pub fn is_valid_ref(r: &str) -> bool {
    r.len() > 1 && r.starts_with('e') && r[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Add https:// to a bare host/path; leave full URLs and schemeless schemes alone.
pub fn normalize_url(input: &str) -> String {
    let lower = input.to_lowercase();
    let no_slash = ["data:", "about:", "blob:", "file:", "chrome:", "view-source:", "javascript:"];
    if input.contains("://") || no_slash.iter().any(|p| lower.starts_with(p)) {
        return input.to_string();
    }
    format!("https://{input}")
}

/// A session name -> a live targetId, opening a fresh background tab when the old one is gone.
pub fn resolve_live_target(name: &str) -> R<(String, bool)> {
    let st = load_session(name);
    if let Some(s) = &st {
        if target_ws_url(&s.target_id)?.is_some() {
            wake(&s.target_id);
            record_used(&s.target_id, Some(name));
            return Ok((s.target_id.clone(), false));
        }
    }
    let target_id = create_tab("about:blank", None)?;
    record_opened(&target_id, Some(name));
    save_session(&SessionState {
        name: name.into(),
        target_id: target_id.clone(),
        url: st.as_ref().and_then(|s| s.url.clone()),
        created_at: iso_now(),
        context: st.and_then(|s| s.context), raw: None,
    });
    Ok((target_id, true))
}

/// A -t value: exact targetId, or a unique prefix.
pub fn resolve_target_id_arg(id: &str) -> R<String> {
    let targets = list_targets()?;
    if let Some(t) = targets.iter().find(|t| t.id == id) {
        return Ok(t.id.clone());
    }
    let pre: Vec<_> = targets.iter().filter(|t| t.id.starts_with(id)).collect();
    match pre.len() {
        1 => Ok(pre[0].id.clone()),
        0 => Err(format!("no live tab with targetId {id}")),
        n => Err(format!("targetId prefix \"{id}\" matches {n} tabs — use more characters")),
    }
}

fn hits(list: Vec<Target>, m: &str) -> Vec<Target> {
    let m = m.to_lowercase();
    list.into_iter().filter(|p| p.url().to_lowercase().contains(&m) || p.title().to_lowercase().contains(&m)).collect()
}

pub fn match_one(m: &str, first: bool) -> R<Target> {
    let h = hits(list_page_targets()?, m);
    if h.is_empty() {
        return Err(format!("no open tab matches \"{m}\" — try `browser-automation list`"));
    }
    if h.len() > 1 && !first {
        let lines: Vec<String> = h.iter().map(|x| format!("  {}  {}", take(x.title(), 30), x.url())).collect();
        return Err(format!("\"{m}\" matches {} tabs — narrow it or pass --first:\n{}", h.len(), lines.join("\n")));
    }
    Ok(h.into_iter().next().unwrap())
}

pub fn match_iframe(m: &str, first: bool) -> R<Target> {
    let frames = list_targets()?.into_iter().filter(|t| t.kind == "iframe").collect();
    let h = hits(frames, m);
    if h.is_empty() {
        return Err(format!(
            "no cross-origin iframe matches \"{m}\" — run `browser-automation list --frames` to see them. (Same-origin iframes aren't separate targets; reach them from the parent page without -F.)"
        ));
    }
    if h.len() > 1 && !first {
        let lines: Vec<String> = h.iter().map(|x| format!("  {}  {}", take(&x.id, 12), take(x.url(), 70))).collect();
        return Err(format!(
            "-F \"{m}\" matches {} iframes — narrow it, address one exactly with `-t <iframeTargetId>` (from `list --frames`), or pass --first:\n{}",
            h.len(),
            lines.join("\n")
        ));
    }
    Ok(h.into_iter().next().unwrap())
}

/// An EXISTING live tab (or OOPIF with -F). Never creates.
pub fn resolve_existing(o: &TargetOpts) -> R<String> {
    if let Some(f) = &o.frame {
        wake_all();
        return Ok(match_iframe(f, o.first)?.id);
    }
    if let Some(t) = &o.target {
        let id = resolve_target_id_arg(t)?;
        wake(&id);
        record_used(&id, None);
        return Ok(id);
    }
    if let Some(m) = &o.r#match {
        let id = match_one(m, o.first)?.id;
        wake(&id);
        record_used(&id, None);
        return Ok(id);
    }
    let name = o.session.clone().unwrap_or_else(default_session_name);
    if let Some(st) = load_session(&name) {
        if target_ws_url(&st.target_id)?.is_some() {
            wake(&st.target_id);
            record_used(&st.target_id, Some(&name));
            return Ok(st.target_id);
        }
    }
    Err(format!(
        "session \"{name}\" has no live tab. Open one with `browser-automation goto -s {name} <url>`, target an existing tab with `-m <url-or-title-substr>`, or run `browser-automation list`."
    ))
}

/// For goto: create+bind a session tab only in pure session mode.
pub fn resolve_or_create(o: &TargetOpts) -> R<(String, bool)> {
    if o.target.is_some() || o.r#match.is_some() {
        return Ok((resolve_existing(o)?, false));
    }
    resolve_live_target(&o.session.clone().unwrap_or_else(default_session_name))
}

fn url_of(target_id: &str) -> R<Option<String>> {
    Ok(list_targets()?.into_iter().find(|t| t.id == target_id).and_then(|t| t.url))
}

pub fn guard_action(command: &str, target_id: &str) -> R<()> {
    if active_allowlist().is_none() {
        return Ok(());
    }
    assert_may_act(command, url_of(target_id)?.as_deref())
}

pub fn guard_read(command: &str, target_id: &str) -> R<()> {
    let Some(list) = active_allowlist() else { return Ok(()) };
    let url = url_of(target_id)?.filter(|u| !u.is_empty()).unwrap_or_else(|| "about:blank".into());
    let d = decide(&url, &list);
    if !d.allowed {
        return Err(format!("{command} refused: {}", d.why));
    }
    Ok(())
}

pub fn guard_screenshot(target_id: &str) -> R<()> {
    if active_allowlist().is_none() {
        return Ok(());
    }
    assert_may_screenshot(url_of(target_id)?.as_deref())
}
