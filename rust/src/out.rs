// Output: consola's non-TTY formats, with every write scrubbed of credentials (core/scrub.ts).
//
// The TS CLI wraps process.stdout/stderr.write so nothing can forget the scrub;
// here every print goes through `write_out` / `write_err`, which is the same rule.

use crate::util::env;
use regex_lite::Regex;
use std::io::Write;
use std::sync::OnceLock;

struct Rule {
    kind: &'static str,
    re: Regex,
    keep: bool,
}

fn rules() -> &'static Vec<Rule> {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |kind, pat: &str, keep| Rule { kind, re: Regex::new(pat).expect("scrub rule"), keep };
        vec![
            r("private key", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----", false),
            r("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", false),
            r("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})\b", false),
            r("Slack token", r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b", false),
            r("Stripe key", r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b|\bwhsec_[A-Za-z0-9]{16,}\b", false),
            r("Google API key", r"\bAIza[0-9A-Za-z_-]{35}\b", false),
            r("JSON Web Token", r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b", false),
            r("bearer token", r"(?i)(\bBearer\s+)[A-Za-z0-9._~+/=-]{20,}", true),
            r(
                "labelled secret",
                r#"(?i)(\b(?:password|passwd|pwd|secret|client[_ -]?secret|api[_ -]?key|access[_ -]?token|auth[_ -]?token|token)\b["']?\s*[:=]\s*["']?)([^\s"'<>,;]{8,})"#,
                true,
            ),
        ]
    })
}

/// Mask what looks like a credential in `text`.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_string();
    for r in rules() {
        out = r
            .re
            .replace_all(&out, |c: &regex_lite::Captures| {
                if r.keep {
                    format!("{}[redacted: {}]", &c[1], r.kind)
                } else {
                    format!("[redacted: {}]", r.kind)
                }
            })
            .into_owned();
    }
    out
}

pub fn scrubbing_on() -> bool {
    if env("BROWSER_AUTOMATION_SCRUB").map(|v| v.to_lowercase()) != Some("off".into()) {
        return true;
    }
    // Always on in a guarded login context.
    match env("BROWSER_AUTOMATION_CONTEXT") {
        Some(name) => crate::store::load_context(&name).map(|c| c.guarded).unwrap_or(false),
        None => false,
    }
}

fn prepare(s: &str) -> String {
    if scrubbing_on() {
        scrub(s)
    } else {
        s.to_string()
    }
}

pub fn write_out(s: &str) {
    let mut o = std::io::stdout().lock();
    if o.write_all(prepare(s).as_bytes()).and_then(|_| o.flush()).is_err() {
        // EPIPE: our reader went away (`… | head`). Not an error.
        std::process::exit(0);
    }
}

pub fn write_err(s: &str) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(prepare(s).as_bytes());
    let _ = e.flush();
}

/// consola's characterFormat: `code` loses its backticks (it is coloured on a TTY),
/// and ` _word_ ` its underscores.
fn cf(s: &str) -> String {
    static RES: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (tick, under) = RES.get_or_init(|| (Regex::new(r"`([^`]+)`").unwrap(), Regex::new(r"\s+_([^_]+)_\s+").unwrap()));
    let a = tick.replace_all(s, "$1");
    under.replace_all(&a, " $1 ").into_owned()
}

// consola, as it prints when stdout is not a TTY (the normal case: an agent captures it).
pub fn log(s: &str) {
    write_out(&format!("{}\n", cf(s)));
}
pub fn success(s: &str) {
    write_out(&format!("✔ {}\n", cf(s)));
}
pub fn info(s: &str) {
    write_out(&format!("ℹ {}\n", cf(s)));
}
pub fn warn(s: &str) {
    write_err(&format!("\n WARN  {}\n\n", cf(s)));
}
pub fn error(s: &str) {
    write_err(&format!("\n ERROR  {}\n\n", cf(s)));
}

/// consola.error + process.exit(1)
pub fn fail(s: &str) -> ! {
    error(s);
    std::process::exit(1)
}

/// Run in a page: the non-empty values of its password fields, its frames' too where reachable.
pub const PASSWORD_VALUES_EXPR: &str = r#"(() => {
  const out = []
  const walk = (doc) => {
    try {
      for (const el of doc.querySelectorAll('input[type=password i]')) if (el.value) out.push(String(el.value))
      for (const f of doc.querySelectorAll('iframe')) { try { if (f.contentDocument) walk(f.contentDocument) } catch {} }
    } catch {}
  }
  walk(document)
  return out
})()"#;

/// Replace each of `values` (four characters or longer) in `text` with a mark.
pub fn mask_values(text: &str, values: &serde_json::Value) -> String {
    let mut out = text.to_string();
    if let Some(arr) = values.as_array() {
        for v in arr {
            let Some(v) = v.as_str() else { continue };
            if v.chars().count() < 4 {
                continue;
            }
            out = out.replace(v, "[redacted: password field]");
            let json = serde_json::to_string(v).unwrap_or_default();
            let json = &json[1..json.len() - 1];
            if json != v {
                out = out.replace(json, "[redacted: password field]");
            }
        }
    }
    out
}
