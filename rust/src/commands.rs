// The commands (src/commands/*.ts), one function each, same output and exit codes.

use crate::allowlist::{active_allowlist, assert_may_load};
use crate::args::Parsed;
use crate::cdp::{self, eval_in, evaluate, force_foreground, list_page_targets, list_targets, with_browser, with_page, Session};
use crate::dom;
use crate::launch::*;
use crate::out::{self, fail, info, log, success, warn};
use crate::renderer::*;
use crate::resolve::*;
use crate::store::*;
use crate::tabs::*;
use crate::tidy::*;
use crate::util::*;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn topts(p: &Parsed) -> TargetOpts {
    TargetOpts { session: p.str("session"), r#match: p.str("match"), target: p.str("target"), first: p.flag("first"), frame: p.str("frame") }
}

fn short(id: &str) -> String {
    take(id, 12)
}

fn need_ref(r: Option<String>, eg: &str) -> String {
    match r {
        Some(r) if is_valid_ref(&r) => r,
        _ => fail(&format!("A ref like \"{eg}\" is required (run `browser-automation snapshot` first)")),
    }
}

fn err_of(v: &Value) -> Option<String> {
    v.get("err").and_then(|e| e.as_str()).map(String::from)
}

fn sget<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

// ── new / goto ─────────────────────────────────────────────────────────────

pub fn new(p: &Parsed) -> R<()> {
    let name = p.str("session").unwrap_or_else(default_session_name);
    let url = p.pos(0).map(|u| normalize_url(&u)).unwrap_or_else(|| "about:blank".into());
    assert_may_load(&url)?;
    crate::ctx::ensure_context_chrome()?;
    let context = active_context_name();
    if load_session(&name).is_some() && !p.flag("force") {
        warn(&format!("Session \"{name}\" already maps to a tab. Use --force to open another, or just `browser-automation goto -s {name} <url>`."));
    }
    let target_id = with_diagnosis(|| cdp::create_tab(&url, None))?;
    record_opened(&target_id, Some(&name));
    save_session(&SessionState { name: name.clone(), target_id: target_id.clone(), url: Some(url.clone()), created_at: iso_now(), context: context.clone() , raw: None});
    let r = ensure_renderer(&target_id, None, None);
    if r.woke {
        warn(&format!("[{name}] the new tab's renderer did not start on its own, so the tab was activated briefly to force one. The Chrome window was raised and handed straight back."));
    }
    if !r.ok {
        let h = probe_renderer();
        if !h.ok {
            fail(&format!("[{name}] tab {}… was created but has no working renderer.\n\n{}", short(&target_id), explain_renderer_failure(&h)));
        }
        warn(&format!(
            "[{name}] tab {}… did not answer yet ({}). Chrome can still create renderers, so this is likely transient — retry the next command.",
            short(&target_id),
            r.reason.clone().unwrap_or_else(|| r.outcome.as_str().into())
        ));
    }
    let mut shown = false;
    if wants_show(p.flag("show")) {
        let o = show_tab(&target_id);
        shown = o == Show::Shown;
        if let Some(n) = describe_not_shown(&o) {
            info(n);
        }
    }
    success(&format!(
        "[{name}] opened {} tab {}…{} → {url}",
        if shown { "and showed" } else { "background" },
        short(&target_id),
        context.map(|c| format!(" in context \"{c}\"")).unwrap_or_default()
    ));
    if let Some(m) = tidy_in_passing(&target_id) {
        info(&m);
    }
    Ok(())
}

pub fn goto(p: &Parsed) -> R<()> {
    let Some(url) = p.pos(0) else { fail("URL is required") };
    let target = normalize_url(&url);
    assert_may_load(&target)?;
    let o = topts(p);
    crate::ctx::ensure_context_chrome()?;
    let context = active_context_name();
    let (mut target_id, created) = with_diagnosis(|| resolve_or_create(&o))?;
    if created {
        let r = ensure_renderer(&target_id, None, None);
        if r.woke {
            warn("The new tab's renderer did not start on its own, so the tab was activated briefly to force one. The Chrome window was raised and handed straight back.");
        }
    }
    let loaded = match cdp::navigate(&target_id, &target) {
        // Only a tab this CLI opened, in its own session: a tab somebody else opened is theirs to close.
        Err(e) if cdp::is_stuck(&e) && !created && o.r#match.is_none() && o.target.is_none() && load_tab(&target_id).is_some_and(|r| r.opened) => {
            let stuck = target_id.clone();
            let name = o.session.clone().unwrap_or_else(default_session_name);
            let loaded = with_diagnosis(|| {
                target_id = cdp::create_tab("about:blank", None)?;
                record_opened(&target_id, Some(&name));
                ensure_renderer(&target_id, None, None);
                cdp::navigate(&target_id, &target)
            })?;
            let _ = cdp::close_tab(&stuck);
            delete_tab(&stuck);
            warn("The page this session had open was stuck and could not be left, so its tab was closed and the session has a new one. Logins are kept.");
            loaded
        }
        r => with_diagnosis(|| r)?,
    };
    if !loaded {
        warn("No load event arrived, so the page may still be loading. The navigation itself was accepted; this is a statement about what could not be confirmed.");
    }
    if wants_show(p.flag("show")) {
        if let Some(n) = describe_not_shown(&show_tab(&target_id)) {
            info(n);
        }
    }
    if o.r#match.is_none() && o.target.is_none() {
        let name = o.session.clone().unwrap_or_else(default_session_name);
        let prev = load_session(&name);
        save_session(&SessionState {
            name: name.clone(),
            target_id: target_id.clone(),
            url: Some(target.clone()),
            created_at: prev.map(|p| p.created_at).unwrap_or_else(iso_now),
            context, raw: None,
        });
        success(&format!("[{name}] {}navigated → {target}", if created { "opened tab + " } else { "" }));
    } else {
        success(&format!("[{}…] navigated → {target}", short(&target_id)));
    }
    if let Some(m) = tidy_in_passing(&target_id) {
        info(&m);
    }
    Ok(())
}

// ── list ───────────────────────────────────────────────────────────────────

pub fn list(p: &Parsed) -> R<()> {
    let sessions = list_sessions();
    // "0 tabs" is only true of a browser that answered. An agent that cannot reach the
    // browser (a sandbox in the way, none running) must not read it as an empty one.
    let (targets, unreachable) = match list_page_targets() {
        Ok(t) => (t, None),
        Err(e) => (vec![], Some(format!("Could not reach the browser, so its tabs are unknown: {e}"))),
    };
    if p.flag("mine") {
        let Some(me) = current_agent() else { fail(NO_AGENT) };
        if let Some(e) = &unreachable {
            fail(e);
        }
        let mine: Vec<(TabRecord, &cdp::Target)> = list_tab_records()
            .into_iter()
            .filter(|r| r.opened && same_agent(r.opened_by.as_ref(), Some(&me)))
            .filter_map(|r| targets.iter().find(|t| t.id == r.target_id).map(|t| (r, t)))
            .collect();
        if p.flag("json") {
            let arr: Vec<Value> = mine
                .iter()
                .map(|(r, t)| {
                    let mut v = r.to_json();
                    if let Value::Object(m) = &mut v {
                        m.insert("url".into(), json!(t.url()));
                        m.insert("title".into(), json!(t.title()));
                    }
                    v
                })
                .collect();
            out::write_out(&format!("{}\n", serde_json::to_string_pretty(&Value::Array(arr)).unwrap_or_default()));
            return Ok(());
        }
        log(&format!("# tabs you opened ({}) — `close --mine` closes them; tabs you found open are not listed and never yours to close", mine.len()));
        let now = crate::tabs::now();
        for (r, t) in &mine {
            log(&format!(
                "  {}  {}{}  used {} ago  {}",
                short(&r.target_id),
                r.session.as_ref().map(|s| format!("({s}) ")).unwrap_or_default(),
                pad(&take(&collapse_ws(t.title()), 28), 28),
                ago(Some(&r.last_used_at), now),
                take(t.url(), 60)
            ));
        }
        return Ok(());
    }
    let frames: Vec<_> = if p.flag("frames") { list_targets().unwrap_or_default().into_iter().filter(|t| t.kind == "iframe").collect() } else { vec![] };
    if p.flag("json") {
        let mut o = serde_json::Map::new();
        o.insert("sessions".into(), Value::Array(sessions.iter().map(|s| s.to_json()).collect()));
        o.insert("targets".into(), Value::Array(targets.iter().map(|t| t.raw.clone()).collect()));
        if p.flag("frames") {
            o.insert("frames".into(), Value::Array(frames.iter().map(|t| t.raw.clone()).collect()));
        }
        if let Some(e) = &unreachable {
            o.insert("error".into(), json!(e));
        }
        out::write_out(&format!("{}\n", serde_json::to_string_pretty(&Value::Object(o)).unwrap_or_default()));
        if let Some(e) = &unreachable {
            fail(e);
        }
        return Ok(());
    }
    if let Some(e) = &unreachable {
        if !sessions.is_empty() {
            log(&format!("# sessions ({} saved; which are live is unknown)", sessions.len()));
        }
        fail(e);
    }
    let live_ids: Vec<&str> = targets.iter().map(|t| t.id.as_str()).collect();
    let is_live = |s: &SessionState| live_ids.contains(&s.target_id.as_str());
    let stale = sessions.iter().filter(|s| !is_live(s)).count();
    let shown: Vec<&SessionState> = if p.flag("all") { sessions.iter().collect() } else { sessions.iter().filter(|s| is_live(s)).collect() };
    if !shown.is_empty() {
        log(&format!("# sessions ({}{})", shown.len(), if p.flag("all") { "" } else { " live" }));
        for s in &shown {
            log(&format!(
                "  {} [{}] {}{}",
                pad(&s.name, 16),
                if is_live(s) { "live" } else { "stale" },
                s.context.as_ref().map(|c| format!("{{{c}}} ")).unwrap_or_default(),
                s.url.clone().unwrap_or_default()
            ));
        }
    } else if !sessions.is_empty() {
        log("# sessions (0 live)");
    }
    if stale > 0 && !p.flag("all") {
        log(&format!("  + {stale} stale bookmark(s) whose tab is gone — `list --all` to see them, `gc --sessions` to clear them"));
    }
    if !sessions.is_empty() {
        log("");
    }
    let where_ = match active_context_name() {
        Some(c) => format!("context \"{c}\"'s Chrome"),
        None => "your automation Chrome".into(),
    };
    log(&format!(
        "# open tabs ({}) in {where_} {} — address with -t <id> or -m <substr>",
        targets.len(),
        if uses_pipe() { String::new() } else { format!(" (:{})", cdp_port()) }
    ));
    for t in &targets {
        let owner = sessions.iter().find(|s| s.target_id == t.id);
        let title = take(&collapse_ws(t.title()), 28);
        log(&format!(
            "  {}  {}{}  {}",
            short(&t.id),
            owner.map(|o| format!("({}) ", o.name)).unwrap_or_default(),
            pad(&title, 28),
            take(t.url(), 70)
        ));
    }
    if p.flag("frames") {
        log("");
        log(&format!("# cross-origin iframes ({}) — address with -F <substr> or -t <id>", frames.len()));
        for f in &frames {
            log(&format!("  {}  {}  {}", short(&f.id), pad(&take(&collapse_ws(f.title()), 28), 28), take(f.url(), 70)));
        }
    }
    Ok(())
}

// ── read / snapshot ────────────────────────────────────────────────────────

pub fn read(p: &Parsed) -> R<()> {
    let sel = p.pos(0);
    let t = resolve_existing(&topts(p))?;
    let text = cdp::evaluate_until(&t, &dom::read_expr(sel.as_deref()), |v| v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false))?;
    out::write_out(&format!("{}\n", text.as_str().unwrap_or("")));
    Ok(())
}

pub fn snapshot(p: &Parsed) -> R<()> {
    let t = resolve_existing(&topts(p))?;
    let snap = cdp::evaluate_until(&t, &dom::snapshot_expr(), |s| s.get("count").and_then(|c| c.as_u64()).unwrap_or(0) > 0)?;
    if p.flag("json") {
        out::write_out(&format!("{}\n", serde_json::to_string_pretty(&snap).unwrap_or_default()));
        return Ok(());
    }
    let oc = snap.get("overlayCount").and_then(|c| c.as_u64()).unwrap_or(0);
    let note = if oc > 0 { format!(" ({oc} in an open overlay, listed first)") } else { String::new() };
    log(&format!("# {}\n# {}\n# {} interactive elements{note}", sget(&snap, "title"), sget(&snap, "url"), snap.get("count").and_then(|c| c.as_u64()).unwrap_or(0)));
    if !sget(&snap, "overlayText").is_empty() {
        log(&format!("# overlay: {}", sget(&snap, "overlayText")));
    }
    for el in snap.get("elements").and_then(|e| e.as_array()).cloned().unwrap_or_default() {
        let label = if sget(&el, "type").is_empty() { sget(&el, "role").to_string() } else { format!("{}[{}]", sget(&el, "role"), sget(&el, "type")) };
        let st = if sget(&el, "state").is_empty() { String::new() } else { format!("[{}] ", sget(&el, "state")) };
        log(&format!("{} {} {st}{}", pad(sget(&el, "ref"), 5), pad(&label, 18), sget(&el, "name")));
    }
    Ok(())
}

// ── click / key / fill ─────────────────────────────────────────────────────

/// Wait until the tab reports focused + visible (2s), then until `ref` is
/// hittable and stable (5s). Returns (x, y, tag) or the reason it never was.
fn actionable_point(s: &mut Session, r: &str, what: &str) -> R<Result<(f64, f64, String), String>> {
    force_foreground(s);
    let deadline = now_ms() + 2000;
    while now_ms() < deadline {
        let f = eval_in(s, "({f:document.hasFocus(),v:document.visibilityState})", false)?;
        if f.get("f").and_then(|x| x.as_bool()) == Some(true) && sget(&f, "v") == "visible" {
            break;
        }
        sleep_ms(50);
    }
    let mut prev: Option<(f64, f64)> = None;
    let mut last = "never became actionable".to_string();
    let deadline = now_ms() + 5000;
    while now_ms() < deadline {
        let a = eval_in(s, &dom::actionability_expr(r), false)?;
        if let Some(e) = err_of(&a) {
            fail(&e);
        }
        let (x, y) = (a.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0), a.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0));
        let hit = a.get("hit").and_then(|v| v.as_bool()).unwrap_or(false);
        let stable = prev.map(|(px, py)| (px - x).abs() < 0.5 && (py - y).abs() < 0.5).unwrap_or(false);
        if hit && stable {
            return Ok(Ok((x, y, sget(&a, "tag").to_string())));
        }
        last = if hit { "position not yet stable (still animating)".into() } else { format!("{what}-point occluded (hit-test miss)") };
        prev = Some((x, y));
        sleep_ms(60);
    }
    Ok(Err(last))
}

pub fn click(p: &Parsed) -> R<()> {
    let r = need_ref(p.pos(0), "e7");
    let t = resolve_existing(&topts(p))?;
    guard_action("click", &t)?;
    if p.flag("trusted") {
        let tag = with_page(&t, |s| {
            let (x, y, tag) = match actionable_point(s, &r, "click")? {
                Ok(v) => v,
                Err(why) => fail(&format!("<{r}> not actionable for a trusted click: {why}")),
            };
            s.send30("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0, "pointerType": "mouse"}))?;
            sleep_ms(20);
            s.send30("Input.dispatchMouseEvent", json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1, "pointerType": "mouse", "force": 0.5}))?;
            s.send30("Input.dispatchMouseEvent", json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1, "pointerType": "mouse"}))?;
            Ok(tag)
        })?;
        success(&format!("clicked {r} <{tag}> (trusted)"));
        return Ok(());
    }
    let v = evaluate(&t, &dom::click_expr(&r), false)?;
    if let Some(e) = err_of(&v) {
        fail(&e);
    }
    let via = sget(&v, "via");
    success(&format!("clicked {r} <{}>{}", sget(&v, "tag"), if via.is_empty() { String::new() } else { format!(" ({via})") }));
    Ok(())
}

pub fn key(p: &Parsed) -> R<()> {
    let r = need_ref(p.pos(0), "e7");
    let Some(k) = p.pos(1).filter(|k| !k.is_empty()) else { fail("A key is required, e.g. `browser-automation key e7 Enter`") };
    let t = resolve_existing(&topts(p))?;
    guard_action("key", &t)?;
    let v = evaluate(&t, &dom::key_expr(&r, &k), false)?;
    if let Some(e) = err_of(&v) {
        fail(&e);
    }
    success(&format!("pressed {k} on {r} <{}>", sget(&v, "tag")));
    Ok(())
}

pub fn fill(p: &Parsed) -> R<()> {
    let r = need_ref(p.pos(0), "e3");
    let Some(value) = p.pos(1) else { fail("A value is required") };
    let t = resolve_existing(&topts(p))?;
    guard_action("fill", &t)?;
    let (native, submit) = (p.flag("native"), p.flag("submit"));
    if native {
        let f = evaluate(&t, &dom::focus_and_select_expr(&r), false)?;
        if let Some(e) = err_of(&f) {
            fail(&e);
        }
        with_page(&t, |s| {
            s.send30("Input.insertText", json!({"text": value}))?;
            if submit {
                s.send30("Input.dispatchKeyEvent", json!({"type": "rawKeyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}))?;
                s.send30("Input.dispatchKeyEvent", json!({"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}))?;
            }
            Ok(())
        })?;
    } else {
        let v = evaluate(&t, &dom::fill_expr(&r, &value, submit), false)?;
        if let Some(e) = err_of(&v) {
            fail(&e);
        }
    }
    if p.flag("verify") {
        let v = evaluate(&t, &dom::read_value_and_tracker_expr(&r), false)?;
        if let Some(e) = err_of(&v) {
            warn(&format!("verify failed to re-read field: {e}"));
        } else {
            let dom_matches = v.get("value").and_then(|x| x.as_str()) == Some(value.as_str());
            let tracker = v.get("trackerValue").filter(|x| !x.is_null());
            let tracker_matches = tracker.map(|x| x.as_str() == Some(value.as_str())).unwrap_or(true);
            if !dom_matches {
                warn(&format!("verify: DOM value is \"{}\" but you requested \"{value}\" — wrong element selected, or the page rewrote it.", sget(&v, "value")));
            } else if !tracker_matches {
                warn(&format!("verify: DOM shows \"{value}\" but React's _valueTracker still holds \"{}\". The form library will likely submit the stale value. Try --native, or capture the form's PUT endpoint and call it directly (see SKILL.md \"Controlled-form state stickiness\").", tracker.and_then(|x| x.as_str()).unwrap_or("")));
            } else if v.get("hasReactFiber").and_then(|x| x.as_bool()) == Some(true) && tracker.is_none() && !native {
                info("verify: field has a React fiber but no _valueTracker — if the next submit serializes the old value, try --native.");
            }
        }
    }
    success(&format!("filled {r} = \"{value}\"{}{}", if native { " [native]" } else { "" }, if submit { " + submitted" } else { "" }));
    Ok(())
}

// ── eval / cdp ─────────────────────────────────────────────────────────────

fn password_values(t: &str) -> Value {
    evaluate(t, out::PASSWORD_VALUES_EXPR, false).unwrap_or(json!([]))
}

pub fn eval(p: &Parsed) -> R<()> {
    let Some(expr) = p.pos(0).filter(|e| !e.is_empty()) else { fail("A JS expression is required") };
    let t = resolve_existing(&topts(p))?;
    guard_action("eval", &t)?;
    let res = with_page(&t, |s| {
        let res = s.send30("Runtime.evaluate", json!({"expression": expr, "returnByValue": true, "awaitPromise": true, "userGesture": false}))?;
        if let Some(e) = cdp::exception_text(&res) {
            return Err(format!("page JS exception: {e}"));
        }
        Ok(res.get("result").cloned().unwrap_or(Value::Null))
    })?;
    let undefined = res.get("type").and_then(|t| t.as_str()) == Some("undefined") || res.get("value").is_none() && res.get("type").and_then(|t| t.as_str()) != Some("object");
    let v = res.get("value").cloned().unwrap_or(Value::Null);
    let mut text = match &v {
        _ if undefined => None,
        Value::String(s) => Some(s.clone()),
        other => Some(serde_json::to_string_pretty(other).unwrap_or_default()),
    };
    if out::scrubbing_on() {
        text = Some(out::mask_values(text.as_deref().unwrap_or(""), &password_values(&t)));
    }
    out::write_out(&format!("{}\n", text.unwrap_or_else(|| "undefined".into())));
    Ok(())
}

const READ_ONLY_PAGE_METHODS: &[&str] = &[
    "Page.captureScreenshot", "Page.getLayoutMetrics", "Page.getFrameTree", "Page.getNavigationHistory", "DOM.getDocument", "DOM.getOuterHTML",
    "DOM.querySelector", "DOM.querySelectorAll", "DOM.describeNode", "DOM.getBoxModel", "Accessibility.getFullAXTree", "Accessibility.getPartialAXTree",
];
const SCREENSHOT_METHODS: &[&str] = &["Page.captureScreenshot", "Page.startScreencast"];
const PAGE_DENIED: &[&str] = &["Network.getAllCookies", "Network.clearBrowserCookies", "Storage.", "Target.", "Browser.", "SystemInfo."];
const ALLOWED_BROWSER_METHODS: &[&str] =
    &["Browser.getVersion", "Browser.getWindowForTarget", "Browser.getWindowBounds", "Target.getTargets", "Target.getTargetInfo", "Target.createTarget", "Target.closeTarget"];

fn page_call_refusal(method: &str, params: &Value) -> Option<String> {
    if PAGE_DENIED.iter().any(|d| if d.ends_with('.') { method.starts_with(d) } else { method == *d }) {
        return Some(format!("{method} reaches beyond this tab's site (other sites' cookies, other tabs or the whole browser)"));
    }
    let cookie = ["Network.getCookies", "Network.setCookies", "Network.deleteCookies", "Network.setCookie"].contains(&method);
    if cookie && ["urls", "url", "domain", "cookies"].iter().any(|k| params.get(*k).is_some()) {
        return Some(format!("{method} with urls, url, domain or cookies can name another site's cookies"));
    }
    None
}

fn valid_method(m: &str) -> bool {
    let Some((d, f)) = m.split_once('.') else { return false };
    let db = d.as_bytes();
    db.len() >= 2 && db[0].is_ascii_uppercase() && db.iter().all(|c| c.is_ascii_alphabetic()) && !f.is_empty() && f.bytes().all(|c| c.is_ascii_alphabetic())
}

pub fn cdp_cmd(p: &Parsed) -> R<()> {
    let method = p.pos(0).unwrap_or_default();
    if !valid_method(&method) {
        fail("A CDP method is required, as Domain.method, e.g. Runtime.evaluate or Target.getTargets");
    }
    let params: Value = match p.pos(1).filter(|x| !x.is_empty()) {
        None => json!({}),
        Some(raw) => {
            let text = if raw == "-" {
                let mut s = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s);
                s
            } else {
                raw
            };
            match serde_json::from_str::<Value>(&text) {
                Err(e) => fail(&format!("the params are not JSON ({e}): pass an object, e.g. '{{\"expression\":\"1+1\"}}', or - to read it from stdin")),
                Ok(v) if v.is_object() => v,
                Ok(_) => fail("the params must be a JSON object, e.g. {} or {\"url\":\"https://example.com\"}"),
            }
        }
    };
    let r = (|| -> R<()> {
        if p.flag("browser") {
            if active_allowlist().is_some() {
                if !ALLOWED_BROWSER_METHODS.contains(&method.as_str()) {
                    return Err(format!("cdp --browser {method} refused: with a site allowlist on, only {} go to the browser target (a browser-level call can reach every site at once, around the per-site rules).", ALLOWED_BROWSER_METHODS.join(", ")));
                }
                if method == "Target.createTarget" {
                    assert_may_load(params.get("url").and_then(|u| u.as_str()).unwrap_or("about:blank"))?;
                }
            }
            let result = with_browser(|s| s.send30(&method, params.clone()))?;
            out::write_out(&format!("{}\n", if result.is_null() { json!({}) } else { result }));
            return Ok(());
        }
        let t = resolve_existing(&topts(p))?;
        if active_allowlist().is_some() {
            if let Some(why) = page_call_refusal(&method, &params) {
                return Err(format!("cdp {method} refused with a site allowlist on: {why}. Use the CLI's commands for this tab instead."));
            }
        }
        if READ_ONLY_PAGE_METHODS.contains(&method.as_str()) {
            guard_read(&format!("cdp {method}"), &t)?;
        } else {
            guard_action(&format!("cdp {method}"), &t)?;
        }
        if SCREENSHOT_METHODS.contains(&method.as_str()) {
            guard_screenshot(&t)?;
        }
        let result = with_page(&t, |s| s.send30(&method, params.clone()))?;
        let text = (if result.is_null() { json!({}) } else { result }).to_string();
        if out::scrubbing_on() {
            let secrets = with_page(&t, |s| s.send30("Runtime.evaluate", json!({"expression": out::PASSWORD_VALUES_EXPR, "returnByValue": true})))
                .ok()
                .and_then(|r| r.get("result").and_then(|x| x.get("value")).cloned())
                .unwrap_or(json!([]));
            out::write_out(&format!("{}\n", out::mask_values(&text, &secrets)));
            return Ok(());
        }
        out::write_out(&format!("{text}\n"));
        Ok(())
    })();
    if let Err(e) = r {
        fail(&e);
    }
    Ok(())
}

// ── screenshot / focus ─────────────────────────────────────────────────────

pub fn screenshot(p: &Parsed) -> R<()> {
    let mut viewport = None;
    if let Some(spec) = p.str("viewport") {
        match cdp::parse_viewport(&spec, p.flag("mobile")) {
            Ok(v) => viewport = Some(v),
            Err(e) => fail(&e),
        }
    } else if p.flag("mobile") || p.flag("reload") {
        fail(&format!("--{} needs --viewport WIDTHxHEIGHT[@SCALE], e.g. --viewport 390x844@3 --mobile", if p.flag("mobile") { "mobile" } else { "reload" }));
    }
    let t = resolve_existing(&topts(p))?;
    guard_screenshot(&t)?;
    let png = cdp::capture_screenshot(&t, p.flag("full"), viewport, p.flag("reload"))?;
    let path = match p.str("out") {
        Some(o) => o,
        None => {
            let dir = home_dir().join(".browser-automation").join("screenshots");
            let _ = fs::create_dir_all(&dir);
            let title = list_page_targets()?.into_iter().find(|x| x.id == t).map(|x| x.title().to_string()).unwrap_or_default();
            let title = if title.is_empty() { "page".to_string() } else { title };
            let mut slug = String::new();
            for c in title.chars() {
                if c.is_ascii_alphanumeric() {
                    slug.push(c);
                } else if !slug.ends_with('-') {
                    slug.push('-');
                }
            }
            let slug = take(slug.strip_prefix('-').unwrap_or(&slug).strip_suffix('-').unwrap_or_else(|| slug.strip_prefix('-').unwrap_or(&slug)), 40);
            ps(&dir.join(format!("{}.png", if slug.is_empty() { "page" } else { &slug })))
        }
    };
    fs::write(&path, &png).map_err(|e| e.to_string())?;
    let vp = viewport
        .map(|v| format!(", {}x{}@{}{}", v.width, v.height, num(v.scale), if v.mobile { " mobile" } else { "" }))
        .unwrap_or_default();
    success(&format!("Saved screenshot ({} bytes{vp})", png.len()));
    out::write_out(&format!("{path}\n"));
    Ok(())
}

fn num(f: f64) -> String {
    if f.fract() == 0.0 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

pub fn focus(p: &Parsed) -> R<()> {
    let raise = p.flag("raise");
    let t = resolve_existing(&topts(p))?;
    if raise {
        cdp::activate_tab(&t)?;
        mark_raised(&t);
    }
    let (focused, vis) = with_page(&t, |s| {
        force_foreground(s);
        let deadline = now_ms() + 2000;
        let mut last = (false, "unknown".to_string());
        while now_ms() < deadline {
            let r = s.send30("Runtime.evaluate", json!({"expression": "({focused:document.hasFocus(),visibility:document.visibilityState})", "returnByValue": true}))?;
            if let Some(v) = r.get("result").and_then(|r| r.get("value")) {
                last = (v.get("focused").and_then(|x| x.as_bool()).unwrap_or(false), sget(v, "visibility").to_string());
            }
            if last.0 && last.1 == "visible" {
                break;
            }
            sleep_ms(50);
        }
        Ok(last)
    })?;
    let how = if raise { "raised to the front" } else { "no window focus taken" };
    if focused && vis == "visible" {
        success(&format!("[{}…] focused + visible ({how})", short(&t)));
        return Ok(());
    }
    warn(&format!(
        "[{}…] hasFocus={focused} visibilityState={vis} ({how}). The page may still defer work it gates on focus. {}",
        short(&t),
        if raise { "" } else { "If the page needs a genuinely front tab, re-run with --raise." }
    ));
    Ok(())
}

// ── close / bind / gc ──────────────────────────────────────────────────────

const NO_AGENT: &str = "Cannot tell which agent you are: set BAC_OWNER (any stable id for your session) before opening tabs, and `--mine` finds them.";

fn close_mine(dry: bool) -> R<()> {
    let Some(me) = current_agent() else { fail(NO_AGENT) };
    let pages = list_page_targets()?;
    let mut closed = 0;
    for r in list_tab_records().into_iter().filter(|r| r.opened && same_agent(r.opened_by.as_ref(), Some(&me))) {
        let Some(t) = pages.iter().find(|t| t.id == r.target_id) else {
            if !dry {
                delete_tab(&r.target_id);
            }
            continue;
        };
        if !dry {
            let _ = cdp::close_tab(&r.target_id);
            delete_tab(&r.target_id);
            for s in list_sessions() {
                if s.target_id == r.target_id {
                    delete_session(&s.name);
                }
            }
        }
        closed += 1;
        log(&format!(
            "  {}  {}  {}{}",
            if dry { "would close" } else { "closed" },
            short(&r.target_id),
            r.session.as_ref().map(|s| format!("({s}) ")).unwrap_or_default(),
            take(t.url(), 70)
        ));
    }
    success(&format!("{closed} tab(s) you opened {}. Tabs you found open were left alone.", if dry { "would be closed" } else { "closed" }));
    Ok(())
}

pub fn close(p: &Parsed) -> R<()> {
    if p.flag("mine") {
        return close_mine(p.flag("dry"));
    }
    let o = topts(p);
    let t = match resolve_existing(&o) {
        Ok(t) => t,
        Err(e) => {
            warn(&e);
            return Ok(());
        }
    };
    if p.flag("tab") {
        let ok = cdp::close_tab(&t).unwrap_or(false);
        delete_tab(&t);
        log(&if ok { format!("Closed tab {}….", short(&t)) } else { format!("Tab {}… was already gone.", short(&t)) });
    }
    let mut forgotten: Vec<String> = vec![];
    for s in list_sessions() {
        if s.target_id == t {
            delete_session(&s.name);
            forgotten.push(s.name);
        }
    }
    if o.r#match.is_none() && o.target.is_none() {
        let name = o.session.clone().unwrap_or_else(default_session_name);
        if !forgotten.contains(&name) {
            delete_session(&name);
            forgotten.push(name);
        }
    }
    if !forgotten.is_empty() {
        success(&format!("Forgot session(s): {}.", forgotten.join(", ")));
    } else if !p.flag("tab") {
        info("No session bound to that tab and --tab not given — nothing to do.");
    }
    Ok(())
}

pub fn bind(p: &Parsed) -> R<()> {
    let name = p.str("session").unwrap_or_else(default_session_name);
    let (m, t) = (p.str("match"), p.str("target"));
    if m.is_none() && t.is_none() {
        fail("Pick the tab to adopt with -m <url/title substr> or -t <targetId>. See `browser-automation list`.");
    }
    let (target_id, url) = if let Some(t) = t {
        let id = resolve_target_id_arg(&t)?;
        let url = list_page_targets()?.into_iter().find(|x| x.id == id).and_then(|x| x.url);
        (id, url)
    } else {
        let hit = match_one(&m.unwrap(), p.flag("first"))?;
        (hit.id, hit.url)
    };
    save_session(&SessionState { name: name.clone(), target_id: target_id.clone(), url: url.clone(), created_at: iso_now(), context: None , raw: None});
    record_used(&target_id, Some(&name));
    success(&format!("Bound session \"{name}\" → {}", url.unwrap_or(target_id)));
    Ok(())
}

fn gc_unused(dry: bool, idle_ms: u64) -> R<()> {
    let pages = list_page_targets()?;
    let sessions = list_sessions();
    let now = crate::tabs::now();
    let doomed: Vec<_> = pages.iter().filter(|t| judge(load_tab(&t.id).as_ref(), idle_ms, now).0 == Verdict::Close).collect();
    let looks = in_parallel(&doomed, |t| (t.id.clone(), look_inside(t)));
    let rows: Vec<_> = pages
        .iter()
        .map(|t| {
            let (mut v, mut why) = judge(load_tab(&t.id).as_ref(), idle_ms, now);
            if v == Verdict::Close {
                // Before closing, look inside: a filled-in form is worth more than a tidy window.
                if let Some((_, l)) = looks.iter().find(|(id, _)| *id == t.id) {
                    if let Some(r) = reason_to_ask(l.as_ref()) {
                        (v, why) = (Verdict::Ask, format!("{r}; {why}"));
                    }
                }
            }
            (t, v, why, sessions.iter().find(|s| s.target_id == t.id).map(|s| s.name.clone()))
        })
        .collect();
    let mut counts = [0usize; 3];
    for (i, v) in [Verdict::Close, Verdict::Ask, Verdict::Keep].into_iter().enumerate() {
        let these: Vec<_> = rows.iter().filter(|r| r.1 == v).collect();
        counts[i] = these.len();
        if these.is_empty() {
            continue;
        }
        let head = match v {
            Verdict::Close => if dry { "would close" } else { "closed" },
            Verdict::Ask => "ask",
            Verdict::Keep => "keep",
        };
        log(&format!("# {head} ({})", these.len()));
        for (t, _, why, session) in these {
            if v == Verdict::Close && !dry {
                close_left_tab(t, load_tab(&t.id).as_ref());
            }
            log(&format!(
                "  {}  {}{}  {}\n      {why}",
                short(&t.id),
                session.as_ref().map(|s| format!("({s}) ")).unwrap_or_default(),
                pad(&take(&collapse_ws(t.title()), 28), 28),
                take(t.url(), 60)
            ));
        }
        log("");
    }
    success(&format!(
        "{} tab(s) {}, {} kept, {} to ask the person about (never closed by gc).",
        counts[0],
        if dry { "would be closed" } else { "closed" },
        counts[2],
        counts[1]
    ));
    if counts[1] > 0 {
        log("  For the `ask` tabs: ask the person which to close, then `close -t <id> --tab` each one they name.");
    }
    Ok(())
}

pub fn gc(p: &Parsed) -> R<()> {
    let dry = p.flag("dry");
    if p.flag("unused") {
        let idle = parse_duration(&p.str("idle").unwrap_or_else(|| "2h".into()))?;
        return gc_unused(dry, idle);
    }
    let (act, act_tab) = if dry { ("would remove", "would close") } else { ("removed", "closed") };
    let sessions = list_sessions();
    let pages = list_page_targets()?;
    let live = |id: &str| pages.iter().any(|t| t.id == id);
    let stale: Vec<_> = sessions.iter().filter(|s| !live(&s.target_id)).collect();
    // Tab records whose tab is gone are bookkeeping too.
    if !dry {
        for r in list_tab_records() {
            if !live(&r.target_id) {
                delete_tab(&r.target_id);
            }
        }
    }
    for s in &stale {
        if !dry {
            delete_session(&s.name);
        }
        log(&format!("  session  {act}  {}  (tab gone: {}…)", s.name, short(&s.target_id)));
    }
    if p.flag("sessions") {
        success(&format!("{} stale session bookmark(s) {act}. No tabs touched.", stale.len()));
        return Ok(());
    }
    let claimed = |id: &str| sessions.iter().find(|s| s.target_id == id && live(&s.target_id)).map(|s| s.name.clone());
    // Probed in parallel, as Promise.all does.
    let probes: Vec<(usize, Option<String>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = pages.iter().enumerate().map(|(i, t)| sc.spawn(move || (i, renderers_answer(&t.id, 4000)))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or((usize::MAX, Some("probe failed".into())))).collect()
    });
    let dead: Vec<_> = probes.iter().filter(|(_, d)| d.is_some()).collect();
    for (i, why) in &dead {
        let t = &pages[*i];
        if !dry {
            let _ = cdp::close_tab(&t.id);
            delete_tab(&t.id);
        }
        let url = take(t.url(), 60);
        log(&format!(
            "  dead tab {act_tab}  {}…  {}{}  — {}",
            short(&t.id),
            claimed(&t.id).map(|o| format!("({o}) ")).unwrap_or_default(),
            if url.is_empty() { "(no url)".into() } else { url },
            why.clone().unwrap_or_default()
        ));
    }
    let orphans: Vec<_> = probes.iter().filter(|(i, d)| d.is_none() && claimed(&pages[*i].id).is_none()).collect();
    if p.flag("orphans") {
        for (i, _) in &orphans {
            let t = &pages[*i];
            if !dry {
                let _ = cdp::close_tab(&t.id);
                delete_tab(&t.id);
            }
            log(&format!("  orphan   {act_tab}  {}…  {}  {}", short(&t.id), pad(&take(t.title(), 28), 28), take(t.url(), 50)));
        }
    }
    log("");
    success(&format!(
        "{} stale bookmark(s) and {} dead tab(s) {}{}.",
        stale.len(),
        dead.len(),
        if dry { "would be removed" } else { "removed" },
        if p.flag("orphans") { format!(", {} orphan tab(s) {act_tab}", orphans.len()) } else { String::new() }
    ));
    if !p.flag("orphans") && !orphans.is_empty() {
        log(&format!("  {} live tab(s) no session claims were left alone — `gc --orphans --dry` to review them.", orphans.len()));
    }
    if !dead.is_empty() && dead.len() == pages.len() {
        warn("Every open tab was dead. That is the shape of a Chrome that can no longer launch renderers, which closing tabs does not fix — run `browser-automation doctor` for the diagnosis.");
    }
    Ok(())
}

// ── port / profile ─────────────────────────────────────────────────────────

pub fn port(p: &Parsed) -> R<()> {
    if !uses_pipe() || p.flag("number") {
        out::write_out(&format!("{}\n", cdp_port()));
        return Ok(());
    }
    out::write_err(&format!(
        "No debugging port: this Chrome is driven over a private pipe, reachable only by this account through the broker at {}.\nUse the CLI's commands to drive it. `port --number` prints the unused port number, if a script needs it.\n",
        socket_path()
    ));
    std::process::exit(3);
}

pub fn profile(p: &Parsed) -> R<()> {
    if !p.flag("migrate") {
        out::write_out(&format!("{}\n", resolve_profile().0));
        return Ok(());
    }
    let m = migrate_profile();
    match m.outcome {
        "moved" => success(&format!("Profile {}. Logins travel with it.", m.detail.unwrap_or_default())),
        "current" => info(&format!("Profile already at {}.", m.dir)),
        "fresh" => info(&format!("No existing profile. Chrome will create {} on first launch.", m.dir)),
        "explicit" => info(&format!("BROWSER_AUTOMATION_PROFILE is set ({}); leaving it where you put it.", m.dir)),
        _ => {
            warn(&format!("Profile not moved — {}", m.detail.unwrap_or_default()));
            std::process::exit(1);
        }
    }
    Ok(())
}

// ── network ────────────────────────────────────────────────────────────────

pub fn network(p: &Parsed) -> R<()> {
    let click = p.str("click");
    if let Some(c) = &click {
        if !is_valid_ref(c) {
            fail("--click expects a ref like e42");
        }
    }
    let t = resolve_existing(&topts(p))?;
    let duration = p.num("duration").unwrap_or(6000);
    let ws = cdp::target_ws_url(&t)?.ok_or_else(|| cdp::target_gone(&t))?;
    let mut s = cdp::connect(&ws, 15000)?;
    let res = (|| -> R<Vec<Value>> {
        // --nav leaves the page anyway, so a load still waiting for its site must not hold this up.
        if p.str("nav").is_some() && !p.flag("reload") {
            cdp::enable_page(&mut s)?;
        }
        if s.send("Network.enable", json!({}), 8000).is_err() {
            return Err("Network.enable stalled — the page renderer is busy. Let the page finish loading and retry, and prefer --click over --reload on heavy SPAs.".into());
        }
        if p.flag("reload") {
            s.send30("Page.enable", json!({}))?;
            s.send30("Page.reload", json!({}))?;
        } else if let Some(n) = p.str("nav") {
            s.send30("Page.navigate", json!({"url": normalize_url(&n)}))?;
        } else if let Some(c) = &click {
            evaluate(&t, &dom::click_expr(c), true)?;
        }
        s.pump_until(now_ms() + duration);
        let mut entries: Vec<Value> = vec![];
        for (m, ev) in s.take_events() {
            let rid = sget(&ev, "requestId").to_string();
            if m == "Network.requestWillBeSent" {
                let req = ev.get("request").cloned().unwrap_or(Value::Null);
                let mut e = serde_json::Map::new();
                e.insert("requestId".into(), json!(rid));
                for (k, from) in [("url", "url"), ("method", "method")] {
                    if let Some(v) = req.get(from) {
                        e.insert(k.into(), v.clone());
                    }
                }
                if let Some(v) = ev.get("type") {
                    e.insert("type".into(), v.clone());
                }
                if let Some(v) = req.get("headers") {
                    e.insert("requestHeaders".into(), v.clone());
                }
                if let Some(v) = req.get("postData") {
                    e.insert("postData".into(), v.clone());
                }
                entries.retain(|x| sget(x, "requestId") != rid);
                entries.push(Value::Object(e));
            } else if m == "Network.responseReceived" {
                if let Some(e) = entries.iter_mut().find(|x| sget(x, "requestId") == rid) {
                    let resp = ev.get("response").cloned().unwrap_or(Value::Null);
                    let o = e.as_object_mut().unwrap();
                    for (k, from) in [("status", "status"), ("mimeType", "mimeType"), ("responseHeaders", "headers")] {
                        if let Some(v) = resp.get(from) {
                            o.insert(k.into(), v.clone());
                        }
                    }
                    if let Some(v) = ev.get("type").filter(|v| !v.is_null()) {
                        o.insert("type".into(), v.clone());
                    }
                }
            }
        }
        let interesting = ["XHR", "Fetch", "Document", "WebSocket", "EventSource"];
        entries.retain(|e| !sget(e, "url").is_empty() && !sget(e, "url").starts_with("data:"));
        if !p.flag("all") {
            entries.retain(|e| interesting.contains(&sget(e, "type")));
        }
        if let Some(f) = p.str("filter") {
            let f = f.to_lowercase();
            entries.retain(|e| sget(e, "url").to_lowercase().contains(&f));
        }
        if p.flag("body") {
            for e in entries.iter_mut() {
                let rid = sget(e, "requestId").to_string();
                if let Ok(b) = s.send30("Network.getResponseBody", json!({"requestId": rid})) {
                    let body = sget(&b, "body").to_string();
                    let text = if b.get("base64Encoded").and_then(|x| x.as_bool()) == Some(true) { String::from_utf8_lossy(&b64_decode(&body)).into_owned() } else { body };
                    e.as_object_mut().unwrap().insert("body".into(), json!(text));
                }
            }
        }
        Ok(entries)
    })();
    s.close();
    let entries = res?;
    if p.flag("json") {
        out::write_out(&format!("{}\n", serde_json::to_string_pretty(&Value::Array(entries)).unwrap_or_default()));
        return Ok(());
    }
    log(&format!("# {} requests", entries.len()));
    for e in &entries {
        let status = e.get("status").map(|s| s.to_string()).unwrap_or_else(|| "—".into());
        log(&format!("{} {} {} {}", pad(sget(e, "method"), 5), pad(&status, 4), pad(sget(e, "type"), 9), take(sget(e, "url"), 100)));
        if p.flag("headers") {
            if !sget(e, "postData").is_empty() {
                log(&format!("      ↑ body: {}", take(sget(e, "postData"), 200)));
            }
            if let Some(h) = e.get("requestHeaders").and_then(|h| h.as_object()) {
                for (k, v) in h {
                    let lk = k.to_lowercase();
                    if ["authorization", "cookie", "x-", "content-type"].iter().any(|p| lk.starts_with(p)) {
                        let v = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
                        log(&format!("      ↑ {k}: {}", take(&v, 120)));
                    }
                }
            }
        }
        if p.flag("body") && !sget(e, "body").is_empty() {
            log(&format!("      ↓ {}", take(&collapse_ws(sget(e, "body")), 300)));
        }
    }
    Ok(())
}

// ── files: setfiles / upload / drop / download ─────────────────────────────

fn abs_files(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|p| {
            let abs = resolve_path(p);
            if !abs.is_file() {
                fail(&format!("no such file: {}", abs.display()));
            }
            ps(&abs)
        })
        .collect()
}

pub fn setfiles(p: &Parsed) -> R<()> {
    let r = need_ref(p.pos(0), "e7");
    let paths: Vec<String> = p.pos.iter().skip(1).cloned().collect();
    if paths.is_empty() {
        fail("At least one file path is required");
    }
    let files = abs_files(&paths);
    let t = resolve_existing(&topts(p))?;
    guard_action("setfiles", &t)?;
    let (tag, ty) = with_page(&t, |s| {
        s.send30("DOM.enable", json!({}))?;
        let ev = s.send30("Runtime.evaluate", json!({"expression": dom::find_ref_expr(&r), "returnByValue": false}))?;
        if let Some(e) = cdp::exception_text(&ev) {
            return Err(format!("resolving ref failed: {e}"));
        }
        let Some(object_id) = ev.get("result").and_then(|x| x.get("objectId")).and_then(|x| x.as_str()).map(String::from) else {
            return Err(format!("ref not found: {r} (re-run `browser-automation snapshot`)"));
        };
        let desc = s.send30("DOM.describeNode", json!({"objectId": object_id}))?;
        let node = desc.get("node").cloned().unwrap_or(json!({}));
        let tag = sget(&node, "nodeName").to_lowercase();
        let attrs: Vec<String> = node.get("attributes").and_then(|a| a.as_array()).map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
        let mut ty = String::new();
        for c in attrs.chunks(2) {
            if c[0] == "type" && c.len() > 1 {
                ty = c[1].clone();
            }
        }
        if tag != "input" || ty.to_lowercase() != "file" {
            return Err(format!(
                "ref {r} is <{tag}{}>, not <input type=file>. For a custom \"attach\" button that opens a file chooser, use `browser-automation upload --click {r} …` instead.",
                if ty.is_empty() { String::new() } else { format!(" type={ty}") }
            ));
        }
        s.send30("DOM.setFileInputFiles", json!({"objectId": object_id, "files": files}))?;
        Ok((tag, ty))
    })?;
    success(&format!("set {} file(s) on {r} <{tag} type={ty}>:", files.len()));
    for f in &files {
        out::write_out(&format!("{f}\n"));
    }
    Ok(())
}

pub fn upload(p: &Parsed) -> R<()> {
    let Some(click) = p.str("click") else { fail("--click <ref> is required (the button that opens the file chooser)") };
    if !is_valid_ref(&click) {
        fail("--click expects a ref like e42 (run `browser-automation snapshot` first)");
    }
    if p.pos.is_empty() {
        fail("At least one file path is required");
    }
    let files = abs_files(&p.pos);
    let t = resolve_existing(&topts(p))?;
    guard_action("upload", &t)?;
    let timeout = p.num("timeout").unwrap_or(15000);
    let (backend, count, delivered, reconnected) = with_page(&t, |s| {
        s.send30("Page.enable", json!({}))?;
        s.send30("DOM.enable", json!({}))?;
        s.send30("Page.setInterceptFileChooserDialog", json!({"enabled": true}))?;
        let r = (|| -> R<(i64, i64, i64, bool)> {
            let c = s.send30("Runtime.evaluate", json!({"expression": dom::click_expr(&click), "returnByValue": true, "userGesture": true}))?;
            if let Some(e) = c.get("result").and_then(|x| x.get("value")).and_then(err_of) {
                return Err(e);
            }
            let Some(opened) = s.wait_event("Page.fileChooserOpened", timeout) else {
                return Err(format!("no file chooser opened within {timeout}ms after clicking {click} — is it the right trigger?"));
            };
            let backend = opened.get("backendNodeId").and_then(|x| x.as_i64()).unwrap_or(0);
            let object_id = s
                .send30("DOM.resolveNode", json!({"backendNodeId": backend}))
                .ok()
                .and_then(|r| r.get("object").and_then(|o| o.get("objectId")).and_then(|x| x.as_str()).map(String::from));
            let mut reconnected = false;
            if let Some(oid) = &object_id {
                let pre = s.send30("Runtime.callFunctionOn", json!({"objectId": oid, "returnByValue": true, "functionDeclaration": UPLOAD_PRE}))?;
                if let Some(v) = pre.get("result").and_then(|x| x.get("value")) {
                    reconnected = v.get("reconnected").and_then(|x| x.as_bool()).unwrap_or(false);
                }
            }
            let set = match &object_id {
                Some(oid) => json!({"objectId": oid, "files": files}),
                None => json!({"backendNodeId": backend, "files": files}),
            };
            s.send30("DOM.setFileInputFiles", set)?;
            let (mut count, mut delivered) = (files.len() as i64, files.len() as i64);
            if let Some(oid) = &object_id {
                let f = UPLOAD_POST.replace("$RE", if reconnected { "true" } else { "false" });
                if let Ok(post) = s.send30("Runtime.callFunctionOn", json!({"objectId": oid, "returnByValue": true, "functionDeclaration": f})) {
                    if let Some(v) = post.get("result").and_then(|x| x.get("value")) {
                        count = v.get("count").and_then(|x| x.as_i64()).unwrap_or(count);
                        let d = v.get("delivered").and_then(|x| x.as_i64()).unwrap_or(-1);
                        delivered = if d >= 0 { d } else { 0 };
                    }
                }
            }
            Ok((backend, count, delivered, reconnected))
        })();
        let _ = s.send30("Page.setInterceptFileChooserDialog", json!({"enabled": false}));
        r
    })?;
    if delivered == 0 {
        fail(&format!("the file chooser opened (backendNodeId {backend}) but the file never reached the page's change handler — the page likely replaced/destroyed the transient input before it could be set. Re-snapshot and confirm --click points at the real trigger, or try again."));
    }
    let note = if reconnected { " (input was detached — re-attached and re-dispatched input/change so the page's handler fired)" } else { "" };
    success(&format!("delivered {} file(s) to the page's file handler via chooser (backendNodeId {backend}){note}:", files.len()));
    for f in &files {
        out::write_out(&format!("{f}\n"));
    }
    if count == 0 {
        info("The app consumed the file and reset the input (normal). This confirms delivery, not staging — re-snapshot or screenshot to verify the attachment chip/preview actually appeared before submitting.");
    } else {
        info("Re-snapshot to confirm the attachment chip/preview appeared before submitting — the DOM changed.");
    }
    Ok(())
}

const UPLOAD_PRE: &str = r#"function(){
            var el=this;
            var was=el.isConnected;
            var reattached=false;
            if(!el.isConnected){
              try{ el.style.display='none'; (document.body||document.documentElement).appendChild(el); reattached=true; }catch(e){}
            }
            el.__baDelivered = -1;
            el.addEventListener('change', function(e){ try{ el.__baDelivered = el.files ? el.files.length : 0; }catch(_){ el.__baDelivered = 0; } }, { once: true });
            return { connected: was, reconnected: reattached };
          }"#;

const UPLOAD_POST: &str = r#"function(){
              var el=this;
              if($RE){
                try{ el.dispatchEvent(new Event('input',{bubbles:true})); }catch(e){}
                try{ el.dispatchEvent(new Event('change',{bubbles:true})); }catch(e){}
              }
              return { count: (el.files?el.files.length:0), delivered: (typeof el.__baDelivered==='number'?el.__baDelivered:-1) };
            }"#;

fn guess_mime(p: &str) -> &'static str {
    let ext = Path::new(p).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "csv" => "text/csv",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

pub fn drop(p: &Parsed) -> R<()> {
    let r = need_ref(p.pos(0), "e7");
    let paths: Vec<String> = p.pos.iter().skip(1).cloned().collect();
    if paths.is_empty() {
        fail("At least one file path is required");
    }
    let files = abs_files(&paths);
    let t = resolve_existing(&topts(p))?;
    guard_action("drop", &t)?;
    if p.flag("js") {
        let specs: Vec<Value> = files
            .iter()
            .map(|f| {
                let name = Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                json!({"name": name, "type": guess_mime(f), "b64": b64_encode(&fs::read(f).unwrap_or_default())})
            })
            .collect();
        let v = evaluate(&t, &dom::drop_expr(&r, &Value::Array(specs)), false)?;
        if let Some(e) = err_of(&v) {
            fail(&e);
        }
        success(&format!(
            "dropped {} file(s) on {r} <{}> (synthetic — re-snapshot/screenshot to confirm the zone accepted them):",
            v.get("count").map(|c| c.to_string()).unwrap_or_default(),
            sget(&v, "tag")
        ));
        for f in &files {
            out::write_out(&format!("{f}\n"));
        }
        return Ok(());
    }
    let tag = with_page(&t, |s| {
        let (x, y, tag) = match actionable_point(s, &r, "drop")? {
            Ok(v) => v,
            Err(why) => fail(&format!("<{r}> not actionable for a drop: {why}")),
        };
        let data = json!({"items": [], "files": files, "dragOperationsMask": 1});
        s.send30("Input.dispatchDragEvent", json!({"type": "dragEnter", "x": x, "y": y, "data": data}))?;
        s.send30("Input.dispatchDragEvent", json!({"type": "dragOver", "x": x, "y": y, "data": data}))?;
        sleep_ms(20);
        s.send30("Input.dispatchDragEvent", json!({"type": "drop", "x": x, "y": y, "data": data}))?;
        Ok(tag)
    })?;
    success(&format!("dropped {} file(s) on {r} <{tag}> (trusted):", files.len()));
    for f in &files {
        out::write_out(&format!("{f}\n"));
    }
    info("Re-snapshot or screenshot to confirm the zone accepted the drop — the DOM changed.");
    Ok(())
}

pub fn download(p: &Parsed) -> R<()> {
    let (click, url) = (p.str("click"), p.str("url"));
    if click.is_none() && url.is_none() {
        fail("Provide --click <ref> or --url <url> to trigger the download");
    }
    if let Some(c) = &click {
        if !is_valid_ref(c) {
            fail("--click expects a ref like e42 (run snapshot first)");
        }
    }
    let t = resolve_existing(&topts(p))?;
    guard_action("download", &t)?;
    let dir = p.str("dir").unwrap_or_else(|| ps(&home_dir().join(".browser-automation").join("downloads")));
    let trigger = match &click {
        Some(c) => dom::click_expr(c),
        None => dom::url_trigger_expr(&url.unwrap()),
    };
    let timeout = p.num("timeout").unwrap_or(30000);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut b = cdp::connect(&cdp::browser_ws_url()?, 15000)?;
    let res = (|| -> R<(String, String, u64)> {
        b.send30("Browser.setDownloadBehavior", json!({"behavior": "allowAndName", "downloadPath": dir, "eventsEnabled": true}))?;
        evaluate(&t, &trigger, true)?;
        let deadline = now_ms() + timeout;
        let mut names: Vec<(String, String)> = vec![];
        loop {
            for (m, ev) in b.take_events() {
                let guid = sget(&ev, "guid").to_string();
                if m == "Browser.downloadWillBegin" && !guid.is_empty() {
                    let n = sget(&ev, "suggestedFilename");
                    names.push((guid.clone(), if n.is_empty() { guid } else { n.to_string() }));
                } else if m == "Browser.downloadProgress" {
                    match sget(&ev, "state") {
                        "completed" => {
                            let guid_path = Path::new(&dir).join(&guid);
                            let name = names.iter().find(|(g, _)| *g == guid).map(|(_, n)| n.clone()).unwrap_or(guid.clone());
                            let mut final_path = guid_path.clone();
                            if name != guid && guid_path.exists() && fs::rename(&guid_path, Path::new(&dir).join(&name)).is_ok() {
                                final_path = Path::new(&dir).join(&name);
                            }
                            let bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or_else(|_| ev.get("receivedBytes").and_then(|x| x.as_u64()).unwrap_or(0));
                            return Ok((ps(&final_path), name, bytes));
                        }
                        "canceled" => return Err("download was canceled".into()),
                        _ => {}
                    }
                }
            }
            if now_ms() >= deadline {
                return Err(format!("download did not complete within {timeout}ms"));
            }
            b.pump_until((now_ms() + 200).min(deadline));
        }
    })();
    b.close();
    let (path, name, bytes) = res?;
    success(&format!("Downloaded {name} ({bytes} bytes)"));
    out::write_out(&format!("{path}\n"));
    Ok(())
}

// ── doctor ─────────────────────────────────────────────────────────────────

pub fn doctor(_p: &Parsed) -> R<()> {
    let ok = |m: &str| log(&format!("  ✓ {m}"));
    let bad = |m: &str| log(&format!("  ✗ {m}"));
    // In place of the Node check: this build is one native binary with no runtime.
    let exe = std::env::current_exe().map(|p| ps(&p)).unwrap_or_else(|_| "?".into());
    ok(&format!("Single-file binary ({exe}), browser-automation {VERSION}, native: no Node or Bun runtime"));
    if uses_pipe() {
        log(&format!("  • Transport: DevTools pipe, served on {} — no debugging port open", socket_path()));
        let on_port = port_chrome_running();
        if on_port.is_none() {
            bad(LISTING_HANGS);
        }
        if on_port == Some(true) {
            bad(&format!("a Chrome of yours is still listening on port {} (from before the pipe): anything on this computer can drive it. Switch it over: browser-automation launch --restart", cdp_port()));
        }
    } else {
        let how = if cfg!(unix) { format!(" — derived from uid {}", uid()) } else { String::new() };
        log(&format!("  • CDP host: {} (port {}{how})", cdp_host(), cdp_port()));
    }
    let (pdir, psrc) = resolve_profile();
    log(&format!("  • Profile:  {pdir}"));
    if psrc == "legacy" {
        log("    ⚠ still inside Chrome's own folder, which an app-hosted session may be refused.");
        log("      Move it (logins included): browser-automation profile --migrate");
    }
    let chrome = chrome_executable();
    match &chrome.path {
        Some(p) => log(&format!("  • Chrome binary: {p} ({})", chrome.source)),
        None => bad(&format!("Chrome binary: not found (looked in {}) — `launch` cannot start one. Install Chrome, or set CHROME.{}", chrome_search_description(), edge_hint(&chrome))),
    }
    if let Some(i) = &chrome.ignored {
        log(&format!("    ⚠ ignoring {i}"));
    }
    if uses_pipe() {
        let h = pipe_health(&[3000, 4000]);
        match &h {
            PipeHealth::Up(product) => ok(&format!("Chrome reachable: {product}")),
            PipeHealth::Down => {
                bad(&format!("No browser on {} — run:  browser-automation launch", socket_path()));
                return Ok(());
            }
            _ => {
                bad(&describe_unanswered(&h, true, false));
                return Ok(());
            }
        }
    } else {
        match crate::ws::http_get(&format!("{}/json/version", cdp_host()), 5000).ok().and_then(|(_, b)| serde_json::from_str::<Value>(&b).ok()) {
            Some(v) => {
                let our = if cfg!(windows) {
                    Some(crate::winlaunch::our_chrome_process(cdp_port()).is_some())
                } else {
                    process_with(&format!("--remote-debugging-port={}", cdp_port()))
                };
                if our.is_none() {
                    bad(LISTING_HANGS);
                }
                if our == Some(false) {
                    bad(&format!("something on port {} is serving CDP ({}) but this account did not start it — it is another user's Chrome, and anything you drive would happen in their browser. Quit Chrome in that account, or set BROWSER_AUTOMATION_PORT to a free port.", cdp_port(), sget(&v, "Browser")));
                    return Ok(());
                }
                ok(&format!("Chrome reachable: {}", sget(&v, "Browser")));
            }
            None => {
                bad(&format!("No CDP browser on {} — run:  browser-automation launch", cdp_host()));
                return Ok(());
            }
        }
    }
    match list_targets() {
        Ok(targets) => {
            let mut by: Vec<(String, usize)> = vec![];
            for t in &targets {
                match by.iter_mut().find(|(k, _)| *k == t.kind) {
                    Some(e) => e.1 += 1,
                    None => by.push((t.kind.clone(), 1)),
                }
            }
            let summary: Vec<String> = by.iter().map(|(k, v)| format!("{v} {k}")).collect();
            ok(&format!("{} targets ({})", targets.len(), summary.join(", ")));
            log("    (per-target CDP — target count never wedges this CLI)");
        }
        Err(_) => bad("Could not enumerate targets"),
    }
    let health = probe_renderer();
    if health.ok {
        ok(&format!("Renderer capacity: a new tab got a live renderer in {}ms", health.ms));
        if health.attempts.iter().any(|a| a.woke) {
            log("    ⚠ it only answered after being activated — this Chrome is slow to give");
            log("      BACKGROUND tabs a renderer (measured: median 367ms, tail past 30s).");
            log("      Commands will work; new tabs may briefly raise the Chrome window.");
        }
        let ev = gather_evidence();
        if ev.rendezvous == Some(false) {
            log(&format!("    ⚠ but the Mach rendezvous service for pid {} is NOT registered —", ev.pid.unwrap_or(0)));
            log("      new renderers are expected to start failing. Restart Chrome soon:");
            log("      browser-automation launch --restart");
        }
    } else {
        bad(&format!("Renderer capacity: FAILED ({})", health.verdict));
        for l in explain_renderer_failure(&health).split('\n') {
            log(&format!("    {l}"));
        }
        log(&format!("    Chrome's own log: {}", chrome_log_path()));
    }
    if let Some(st) = recent_probe_stats() {
        log(&format!(
            "  • last {} renderer probe(s): {} failed{}",
            st.n,
            st.failures,
            if st.median >= 0 { format!(", median {}ms, slowest success {}ms", st.median, st.worst) } else { String::new() }
        ));
    }
    let sessions = list_sessions();
    let live = list_targets().map(|ts| sessions.iter().filter(|s| ts.iter().any(|t| t.id == s.target_id)).count()).unwrap_or(0);
    let stale = sessions.len() - live;
    log(&format!("  • {} known session(s): {live} live, {stale} stale", sessions.len()));
    if !sessions.is_empty() {
        let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
        let shown = names.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
        let more = if names.len() > 12 { format!(", … (+{} more — `browser-automation list`)", names.len() - 12) } else { String::new() };
        log(&format!("    {shown}{more}"));
    }
    if stale > 20 {
        log(&format!("    {stale} stale bookmarks point at tabs that no longer exist — `browser-automation gc --dry` to review."));
    }
    Ok(())
}

// ── launch ─────────────────────────────────────────────────────────────────

/// Set when this `launch` started Chrome itself (not "already running").
static JUST_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The startup tab of a Chrome that just started: its renderer's answer time, if it gave one.
/// Chrome answers on the pipe a moment before it has opened that tab (measured ~50ms), so wait
/// briefly for it, but not long: a Chrome started with `--no-startup-window` (an app's wrapper)
/// never opens one, and then the full probe is the quicker way. On macOS and Windows that is every
/// Chrome this starts (broker::STARTUP_ARG), so there it is not asked.
fn startup_tab_answers() -> Option<u64> {
    let started = now_ms();
    let id = loop {
        if let Some(t) = list_page_targets().ok().and_then(|p| p.into_iter().next()) {
            break t.id;
        }
        if now_ms() - started > 500 {
            return None;
        }
        sleep_ms(25);
    };
    let a = ask_renderer(&id, 2000);
    (a.outcome == Outcome::Ok).then_some(now_ms() - started)
}

pub fn launch(p: &Parsed) -> R<()> {
    let (status, restart) = (p.flag("status"), p.flag("restart"));
    if uses_pipe() {
        if !launch_pipe(status, restart) {
            std::process::exit(1);
        }
        if status {
            return Ok(());
        }
    } else if cfg!(windows) {
        if !launch_windows(status, restart) {
            std::process::exit(1);
        }
        if status {
            return Ok(());
        }
    } else {
        launch_port_script(status, restart)?;
    }
    // A Chrome this command just started cannot have lost the ability to make renderers
    // (that takes a long-lived process), so the startup tab answering is proof enough and
    // saves creating and closing a probe tab. Anything short of a clean answer falls back
    // to the full probe below.
    if !crate::broker::STARTS_WITHOUT_WINDOW && JUST_STARTED.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(ms) = startup_tab_answers() {
            success(&format!("Renderer check: the startup tab answered in {ms}ms — this Chrome works."));
            return Ok(());
        }
    }
    let health = probe_renderer();
    if health.ok {
        let woke = health.attempts.iter().any(|a| a.woke);
        success(&format!(
            "Renderer capacity: a new tab got a live renderer in {}ms — this Chrome works.{}",
            health.ms,
            if woke { " (It had to be activated to get there — this browser is slow to give background tabs a renderer.)" } else { "" }
        ));
        return Ok(());
    }
    out::error(if health.verdict == "wedged" {
        "Chrome is up, but it can never make a renderer again — this browser is unusable.\n"
    } else {
        "Chrome is up, but a new tab did not get a working renderer in time.\n"
    });
    for l in explain_renderer_failure(&health).split('\n') {
        log(l);
    }
    log(&format!("\nChrome's own log: {}", chrome_log_path()));
    std::process::exit(1);
}

/// BROWSER_AUTOMATION_CDP on macOS/Linux: the TS CLI hands this to scripts/launch-chrome.sh.
fn launch_port_script(status: bool, restart: bool) -> R<()> {
    let script = match launch_script_path() {
        Ok(s) => s,
        Err(e) => fail(&format!("launch-chrome.sh: {e}")),
    };
    let port = cdp_port().to_string();
    let bash = |extra: &[&str]| -> i32 {
        std::process::Command::new("bash")
            .arg(&script)
            .args(["--port", &port])
            .args(extra)
            .env("BA_CONTEXT_FLAG", active_context_name().unwrap_or_default())
            .status()
            .map(|s| s.code().unwrap_or(1))
            .unwrap_or(1)
    };
    if status {
        // The profile is passed too: the script would otherwise ask a CLI beside it
        // (dist/index.js) or on PATH, and a binary shipped inside an app has neither.
        std::process::exit(bash(&["--status", "--profile", &resolve_profile().0]));
    }
    if restart {
        if let Ok(t) = list_page_targets() {
            info(&format!("Restarting Chrome on :{} — closing {} open tab(s).", cdp_port(), t.len()));
        }
        let _ = cdp::close_browser();
        let c = bash(&["--stop", "--profile", &resolve_profile().0]);
        if c != 0 {
            std::process::exit(c);
        }
    }
    let m = migrate_profile();
    report_migration(&m, true);
    crate::ctx::personalize_if_needed();
    let chrome = chrome_executable();
    if let Some(i) = &chrome.ignored {
        warn(&format!("Ignoring {i}."));
    }
    let mut extra = vec!["--profile", m.dir.as_str()];
    if let Some(c) = &chrome.path {
        extra.extend(["--chrome", c.as_str()]);
    }
    let c = bash(&extra);
    if c != 0 {
        std::process::exit(c);
    }
    Ok(())
}

fn drive_it_line() -> String {
    format!(
        "Drive it with: browser-automation goto -s <session>{}",
        match active_context_name() {
            Some(c) => format!(" --context {c} <url>  (a session opened in it follows it; later commands need no --context)"),
            None => " <url>".into(),
        }
    )
}

/// Windows on the port (core/launch-windows.ts): the launch script's contract,
/// printing the lines the script prints. false: stop before the health check.
fn launch_windows(status_only: bool, restart: bool) -> bool {
    use crate::winlaunch::{cdp_up, start_chrome, stop_our_chrome, Started, Stopped};
    let port = cdp_port();
    if status_only {
        let up = cdp_up(port);
        log(&format!("Chrome CDP on :{port} is {}", if up { "up" } else { "NOT running" }));
        return up;
    }
    if restart {
        if let Ok(t) = list_page_targets() {
            info(&format!("Restarting Chrome on :{port} — closing {} open tab(s).", t.len()));
        }
        match stop_our_chrome(port, warn) {
            Ok(Stopped::NotOurs) => {
                out::error(&format!("Refusing to restart a Chrome this account did not start (something else serves :{port})."));
                return false;
            }
            Ok(_) => {}
            Err(e) => {
                out::error(&e);
                return false;
            }
        }
    }
    let m = migrate_profile();
    report_migration(&m, false);
    crate::ctx::personalize_if_needed();
    match start_chrome(port, &m.dir, &chrome_log_path()) {
        Started::AlreadyRunning => {
            log(&format!("Already running on :{port} — the port is held."));
            log(&drive_it_line());
            log("(Port held is not health. Check it works: browser-automation doctor)");
            true
        }
        Started::Launched(secs) => {
            log(&format!("Chrome launched on :{port} in {secs}s (profile: {}, log: {})", m.dir, chrome_log_path()));
            log(&drive_it_line());
            true
        }
        Started::NotOurs => {
            out::error(&format!("Something on this computer is already serving CDP on port {port}, and it is not a Chrome this account started. Driving it would act in ANOTHER user's browser — quit Chrome in that account, or set BROWSER_AUTOMATION_PORT to a free port for this one."));
            false
        }
        Started::NoChrome => {
            out::error(&format!("No Chrome was found (looked in {}). Install Chrome — winget install --id Google.Chrome -e — or set BROWSER_AUTOMATION_CHROME to chrome.exe, or BROWSER_AUTOMATION_EDGE=1 to use Edge.", chrome_search_description()));
            false
        }
        Started::Timeout(log_path) => {
            out::error(&format!("Chrome did not serve CDP on :{port} within 60s. Chrome's log: {log_path}"));
            false
        }
    }
}

fn report_migration(m: &Migration, in_use: bool) {
    let d = m.detail.clone().unwrap_or_default();
    match m.outcome {
        "moved" => success(&format!("Profile {d} — logins travel with it.")),
        "refused" | "failed" => warn(&format!("Profile not moved: {d}")),
        "in-use" if in_use => info(&format!("Profile not moved yet: {d}")),
        _ => {}
    }
}

fn launch_pipe(status_only: bool, restart: bool) -> bool {
    let drive_it = drive_it_line();
    if status_only {
        let h = pipe_health(&[3000, 4000]);
        match &h {
            PipeHealth::Up(_) => log(&format!("Chrome is up on the pipe ({})", socket_path())),
            PipeHealth::Down => log(&format!("Chrome is NOT running (nothing answers on {})", socket_path())),
            _ => log(&describe_unanswered(&h, true, false)),
        }
        return matches!(h, PipeHealth::Up(_));
    }
    let on_port = port_chrome_running();
    if on_port.is_none() {
        warn(&format!("Not checked for a browser from before the pipe: {LISTING_HANGS}."));
    }
    if on_port == Some(true) {
        let theirs = port_chrome_profile();
        let mine = resolve_profile().0;
        let where_ = format!("port {}{}", cdp_port(), theirs.as_ref().map(|t| format!(" (profile {t})")).unwrap_or_default());
        if !theirs.as_deref().map(|t| same_dir(t, &mine)).unwrap_or(false) {
            warn(&format!("This account also has a browser listening on {where_}; anything on this computer can drive it. It is not this one, so it is left alone."));
        } else if !restart {
            out::error(&format!("This browser is still running on {where_}, from before the move to the pipe, and anything on this computer can drive it. Switch it over:\n  browser-automation launch --restart\nThat quits it (closing its tabs; logins are kept) and starts it again on the pipe."));
            return false;
        } else {
            info(&format!("Quitting this browser on {where_} to start it again on the pipe."));
            if cfg!(windows) {
                if let Err(e) = crate::winlaunch::stop_port_chrome(cdp_port(), quit_port_chrome, warn) {
                    out::error(&e);
                    return false;
                }
            } else {
                quit_port_chrome();
                // The script's quit-and-wait: it waits for THAT profile's lock to
                // go before it escalates to signals.
                let script = match launch_script_path() {
                    Ok(s) => s,
                    Err(e) => {
                        out::error(&format!("launch-chrome.sh: {e}"));
                        return false;
                    }
                };
                let theirs = theirs.unwrap_or_default();
                let ok = std::process::Command::new("bash")
                    .arg(&script)
                    .args(["--port", &cdp_port().to_string(), "--stop", "--profile", &theirs])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    return false;
                }
            }
        }
    }
    let mut h = pipe_health(&[3000, 4000]);
    let mut i = 0;
    while matches!(h, PipeHealth::Unanswered { starting: true, .. }) && i < 60 {
        sleep_ms(1000);
        h = pipe_health(&[2000]);
        i += 1;
    }
    match &h {
        PipeHealth::Up(_) => {
            if !restart {
                log(&format!("Already running on the pipe ({}).", socket_path()));
                log(&drive_it);
                return true;
            }
            let tabs = list_page_targets().map(|t| t.len().to_string()).unwrap_or_else(|_| "?".into());
            info(&format!("Restarting Chrome — closing {tabs} open tab(s)."));
            if let Err(e) = stop_broker(false) {
                out::error(&e);
                return false;
            }
        }
        PipeHealth::Down => {}
        _ => {
            warn(&format!("{} Replacing it.", describe_unanswered(&h, false, true)));
            if let Err(e) = stop_broker(true) {
                out::error(&e);
                return false;
            }
        }
    }
    let m = migrate_profile();
    report_migration(&m, false);
    crate::ctx::personalize_if_needed();
    if cfg!(target_os = "macos") && m.dir == legacy_profile_dir() {
        out::error(&format!(
            "The profile is still inside Chrome's own folder ({}), where macOS refuses a Chrome started with the DevTools pipe.{}",
            m.dir,
            m.detail.map(|d| format!(" {d}")).unwrap_or_default()
        ));
        return false;
    }
    let chrome = chrome_executable();
    if let Some(i) = &chrome.ignored {
        warn(&format!("Ignoring {i}."));
    }
    let Some(path) = chrome.path.clone() else {
        out::error(&format!("No Chrome was found (looked for {}). Install Chrome, or set BROWSER_AUTOMATION_CHROME to a Chromium browser's binary.{}", chrome_search_description(), edge_hint(&chrome)));
        return false;
    };
    match start_broker(&path, &m.dir, &chrome_log_path()) {
        Err(reason) => {
            out::error(&reason);
            false
        }
        Ok(secs) => {
            JUST_STARTED.store(true, std::sync::atomic::Ordering::SeqCst);
            let win = cfg!(windows);
            log(&format!(
                "Chrome launched on the pipe in {secs}s (profile: {}, {}: {}, log: {})",
                m.dir,
                if win { "pipe" } else { "socket" },
                socket_path(),
                chrome_log_path()
            ));
            log(&format!("No debugging port is open: only this account can reach it, through the {}.", if win { "named pipe" } else { "socket" }));
            log(&drive_it);
            true
        }
    }
}

// ── broker / context ───────────────────────────────────────────────────────

pub fn broker(p: &Parsed) -> R<()> {
    let al = crate::allowlist::allowlist_dir();
    if let Some(r) = guarded_start_refusal(al.as_deref()) {
        out::write_err(&format!("broker: {r}\n"));
        std::process::exit(1);
    }
    let socket = if cfg!(windows) { format!(r"\\.\pipe\browser-automation-{}", random_hex(32)) } else { socket_path() };
    crate::broker::run_broker(crate::broker::BrokerOptions {
        chrome: p.str("chrome").unwrap_or_default(),
        profile: p.str("profile").unwrap_or_default(),
        log: p.str("log").unwrap_or_default(),
        dir: ps(&broker_dir()),
        socket,
        allowlist: al.map(|d| (d, env("BROWSER_AUTOMATION_CONTEXT"))),
    })
}

fn as_chrome<T>(name: Option<&str>, f: impl FnOnce() -> T) -> T {
    let saved = env("BROWSER_AUTOMATION_CONTEXT");
    set_env("BROWSER_AUTOMATION_CONTEXT", name);
    let r = f();
    set_env("BROWSER_AUTOMATION_CONTEXT", saved.as_deref());
    r
}

fn up() -> bool {
    if uses_pipe() {
        return pipe_up(1500);
    }
    crate::ws::http_get(&format!("{}/json/version", cdp_host()), 1500).map(|(s, _)| (200..300).contains(&s)).unwrap_or(false)
}

pub fn context(p: &Parsed) -> R<()> {
    let action = p.pos(0).unwrap_or_else(|| "list".into());
    let name = p.pos(1);
    if action == "list" || action == "ls" {
        let all = list_contexts();
        let sessions = list_all_sessions();
        let project = env("BAC_CONTEXT");
        let row = |label: &str, name: Option<&str>, color: Option<&str>| {
            as_chrome(name, || {
                let on = up();
                let pid = if on { browser_pid() } else { None };
                let users: Vec<&str> = sessions.iter().filter(|s| s.context.as_deref() == name).map(|s| s.name.as_str()).collect();
                format!(
                    "  {} [{}]{}{}{}{}{}",
                    pad(label, 22),
                    if on { "running" } else { "stopped" },
                    pid.map(|p| format!(" pid {p}")).unwrap_or_default(),
                    color.map(|c| format!("  {c} window")).unwrap_or_default(),
                    if name.and_then(load_context).map(|c| c.guarded).unwrap_or(false) { "  guarded" } else { "" },
                    if name.is_some() && name == project.as_deref() { "  ← BAC_CONTEXT" } else { "" },
                    if users.len() > 6 {
                        format!("  {} sessions", users.len())
                    } else if !users.is_empty() {
                        format!("  sessions: {}", users.join(", "))
                    } else {
                        String::new()
                    }
                )
            })
        };
        log(&format!("# Chromes driven by browser-automation, each on its own pipe — login contexts' profiles under {}", contexts_dir().display()));
        log(&row("(your automation Chrome)", None, None));
        for r in &all {
            log(&row(&r.name, Some(&r.name), r.color.as_deref()));
        }
        if all.is_empty() {
            log("  No login contexts yet. Open one with: browser-automation new -s <session> --context <name> <url>");
        }
        return Ok(());
    }
    let Some(mut r) = name.as_deref().and_then(load_context) else {
        fail(&match &name {
            Some(n) => format!("No context named \"{n}\" — see `browser-automation context`."),
            None => format!("{action} needs a context name."),
        });
    };
    let running = |r: &ContextRecord| as_chrome(Some(&r.name), up);
    match action.as_str() {
        "guard" => {
            if r.guarded {
                info(&format!("\"{}\" is already guarded.", r.name));
                return Ok(());
            }
            r.guarded = true;
            save_context(&r)?;
            success(&format!(
                "\"{}\" is guarded: its Chrome starts only with a site allowlist (BROWSER_AUTOMATION_ALLOWLIST), and its credential masking cannot be turned off. {}",
                r.name,
                if running(&r) { "It is running now: stop it and start it again so this applies." } else { "" }
            ));
        }
        "stop" => {
            if !running(&r) {
                info(&format!("\"{}\" is not running.", r.name));
                return Ok(());
            }
            set_env("BROWSER_AUTOMATION_CONTEXT", Some(&r.name));
            cdp::close_browser()?;
            let users: Vec<String> = list_all_sessions().into_iter().filter(|s| s.context.as_deref() == Some(&r.name)).map(|s| s.name).collect();
            success(&format!(
                "Asked the Chrome for \"{}\" to quit. Its logins stay in its profile; the next {} starts it again.",
                r.name,
                match users.first() {
                    Some(u) => format!("`goto -s {u} <url>` (or any goto in one of its sessions)"),
                    None => format!("`goto -s <session> --context {} <url>`", r.name),
                }
            ));
        }
        "forget" => {
            if running(&r) {
                fail(&format!("\"{}\" is running — stop it first: browser-automation context stop {}", r.name, r.name));
            }
            let gone: Vec<String> = list_all_sessions().into_iter().filter(|s| s.context.as_deref() == Some(&r.name)).map(|s| s.name).collect();
            for s in &gone {
                delete_session(s);
            }
            remove_context(&r.name);
            if p.flag("delete-profile") {
                let _ = fs::remove_dir_all(contexts_dir().join(&r.name));
            }
            success(&format!(
                "Forgot context \"{}\"{}. {}",
                r.name,
                if gone.is_empty() { String::new() } else { format!(" and its session(s) {}", gone.join(", ")) },
                if p.flag("delete-profile") { "Its profile is deleted.".to_string() } else { format!("Its profile is kept at {} (--delete-profile removes it).", r.profile_dir) }
            ));
        }
        _ => fail(&format!("Unknown action \"{action}\" — use list, guard <name>, stop <name> or forget <name>.")),
    }
    Ok(())
}
