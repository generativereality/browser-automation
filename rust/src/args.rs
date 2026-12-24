// The command-line surface: a POSIX pre-parser (core/argv.ts) and gunshi's
// help layout, by hand. No clap: the TS CLI already parses by hand before gunshi
// sees anything, and this keeps the binary small.

use crate::out;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Str,
    Bool,
    Num,
    Pos,
}

pub struct Arg {
    pub name: &'static str,
    pub kind: Kind,
    pub short: Option<char>,
    pub desc: String,
    pub required: bool,
}

pub fn s(name: &'static str, short: Option<char>, desc: &str) -> Arg {
    Arg { name, kind: Kind::Str, short, desc: desc.into(), required: false }
}
pub fn b(name: &'static str, short: Option<char>, desc: &str) -> Arg {
    Arg { name, kind: Kind::Bool, short, desc: desc.into(), required: false }
}
pub fn n(name: &'static str, desc: &str) -> Arg {
    Arg { name, kind: Kind::Num, short: None, desc: desc.into(), required: false }
}
pub fn p(name: &'static str, desc: &str) -> Arg {
    Arg { name, kind: Kind::Pos, short: None, desc: desc.into(), required: false }
}

pub struct CmdSpec {
    pub name: &'static str,
    pub desc: String,
    pub args: Vec<Arg>,
}

#[derive(Default)]
pub struct Parsed {
    pub values: HashMap<String, String>,
    pub flags: HashMap<String, bool>,
    /// Positionals after the subcommand (TS: ctx.positionals.slice(1)).
    pub pos: Vec<String>,
}

impl Parsed {
    pub fn str(&self, k: &str) -> Option<String> {
        self.values.get(k).cloned()
    }
    pub fn flag(&self, k: &str) -> bool {
        self.flags.get(k).copied().unwrap_or(false)
    }
    pub fn num(&self, k: &str) -> Option<u64> {
        self.values.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0).map(|v| v as u64)
    }
    pub fn pos(&self, i: usize) -> Option<String> {
        self.pos.get(i).cloned()
    }
}

fn option_shaped(a: &str) -> bool {
    let b = a.as_bytes();
    (b.len() >= 2 && b[0] == b'-' && b[1].is_ascii_alphanumeric()) || (b.len() >= 3 && b.starts_with(b"--") && b[2].is_ascii_alphanumeric())
}

fn hint(sub: &str, pos: &[String], token: &str) -> String {
    let ex: Vec<String> = pos.iter().map(|x| x.as_str()).chain([token]).map(|x| format!("'{x}'")).collect();
    format!("To pass it as a value, put '--' before the positionals: browser-automation {sub} [options] -- {}", ex.join(" "))
}

/// canonicalize() from core/argv.ts, producing the parsed values directly.
/// Err = UsageError message.
pub fn parse(sub: &str, rest: &[String], spec: &CmdSpec) -> Result<Parsed, String> {
    let mut all: Vec<(&str, Kind, Option<char>)> = vec![("help", Kind::Bool, Some('h')), ("version", Kind::Bool, Some('v'))];
    for a in &spec.args {
        all.push((a.name, a.kind, a.short));
    }
    let find = |name: &str| all.iter().rev().find(|x| x.0 == name).copied();
    let by_short = |c: char| all.iter().rev().find(|x| x.2 == Some(c)).copied();
    let mut out = Parsed::default();
    let set = |out: &mut Parsed, name: &str, kind: Kind, v: Option<String>| {
        if kind == Kind::Bool {
            out.flags.insert(name.into(), true);
        } else if let Some(v) = v {
            out.values.insert(name.into(), v);
        }
    };
    let mut i = 0;
    let mut terminated = false;
    while i < rest.len() {
        let arg = &rest[i];
        i += 1;
        if !terminated && arg == "--" {
            terminated = true;
            continue;
        }
        if terminated || !option_shaped(arg) {
            out.pos.push(arg.clone());
            continue;
        }
        if let Some(body) = arg.strip_prefix("--") {
            let (name, inline) = match body.find('=') {
                Some(e) => (&body[..e], Some(body[e + 1..].to_string())),
                None => (body, None),
            };
            let Some((_, kind, _)) = find(name).filter(|x| x.1 != Kind::Pos) else {
                return Err(format!("'{arg}' is not an option of '{sub}'. {}", hint(sub, &out.pos, arg)));
            };
            if kind == Kind::Bool {
                if inline.is_some() {
                    return Err(format!("'--{name}' is a flag and takes no value (got '{arg}')"));
                }
                set(&mut out, name, kind, None);
                continue;
            }
            let v = match inline {
                Some(v) => v,
                None if i < rest.len() => {
                    i += 1;
                    rest[i - 1].clone()
                }
                None => return Err(format!("'{arg}' needs a value")),
            };
            set(&mut out, name, kind, Some(v));
            continue;
        }
        let chars: Vec<char> = arg.chars().collect();
        let mut j = 1;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            let Some((name, kind, _)) = by_short(c) else {
                let t = format!("-{c}");
                return Err(format!("'{t}' is not an option of '{sub}'. {}", hint(sub, &out.pos, &t)));
            };
            if kind == Kind::Bool {
                set(&mut out, name, kind, None);
                continue;
            }
            let mut rem: String = chars[j..].iter().collect();
            if let Some(r) = rem.strip_prefix('=') {
                rem = r.to_string();
            }
            let v = if !rem.is_empty() {
                rem
            } else if i < rest.len() {
                i += 1;
                rest[i - 1].clone()
            } else {
                return Err(format!("'-{c}' needs a value"));
            };
            set(&mut out, name, kind, Some(v));
            break;
        }
    }
    Ok(out)
}

/// gunshi's checks after parsing: required positionals and options. Messages go to stdout, exit 1.
pub fn validate(spec: &CmdSpec, p: &Parsed) {
    let mut errs = vec![];
    let mut k = 0;
    for a in &spec.args {
        if a.kind == Kind::Pos {
            if p.pos.len() <= k {
                errs.push(format!("Positional argument '{}' is required", a.name));
            }
            k += 1;
        } else if a.required && !p.values.contains_key(a.name) && !p.flags.contains_key(a.name) {
            errs.push(format!("Optional argument '--{}' is required", a.name));
        }
    }
    if !errs.is_empty() {
        out::write_out(&format!("{}\n", errs.join("\n")));
        std::process::exit(1);
    }
}

fn label(a: &Arg) -> String {
    let long = match a.kind {
        Kind::Bool => format!("--{}", a.name),
        _ => format!("--{} <{}>", a.name, a.name),
    };
    match a.short {
        Some(c) => format!("-{c}, {long}"),
        None => long,
    }
}

fn padr(s: &str, w: usize) -> String {
    crate::util::pad(s, w)
}

/// A subcommand's --help, laid out as gunshi does.
pub fn render_help(spec: &CmdSpec) -> String {
    let pos: Vec<&Arg> = spec.args.iter().filter(|a| a.kind == Kind::Pos).collect();
    let mut opts: Vec<(String, String)> = spec.args.iter().filter(|a| a.kind != Kind::Pos).map(|a| (label(a), a.desc.clone())).collect();
    opts.push(("-h, --help".into(), "Display this help message".into()));
    opts.push(("-v, --version".into(), "Display this version".into()));
    let mut s = format!("{}\n\nUSAGE:\n  browser-automation {} <OPTIONS>", spec.desc, spec.name);
    for a in &pos {
        s.push_str(&format!(" <{}>", a.name));
    }
    s.push_str("\n\n");
    if !pos.is_empty() {
        let w = pos.iter().map(|a| a.name.chars().count()).max().unwrap_or(0) + 11;
        s.push_str("ARGUMENTS:\n");
        for a in &pos {
            s.push_str(&format!("  {}{}\n", padr(a.name, w), a.desc));
        }
        s.push('\n');
    }
    let w = opts.iter().map(|o| o.0.chars().count()).max().unwrap_or(0) + 10;
    s.push_str("OPTIONS:\n");
    for (l, d) in &opts {
        s.push_str(&format!("  {}{}\n", padr(l, w), d));
    }
    s.push('\n');
    s
}

/// The root --help: gunshi lists every map entry, aliases under the command's own name.
pub fn render_root_help(entries: &[(&str, &CmdSpec)], description: &str) -> String {
    let names: Vec<&str> = entries.iter().map(|e| e.1.name).chain(["browser-automation"]).collect();
    let w = names.iter().map(|n| n.len()).max().unwrap_or(0) + 10;
    let mut s = String::from("USAGE:\n  browser-automation [browser-automation] <OPTIONS>\n  browser-automation <COMMANDS>\n\nCOMMANDS:\n");
    for (_, spec) in entries {
        s.push_str(&format!("  {}{}  \n", padr(spec.name, w), spec.desc));
    }
    s.push_str(&format!("  {}{}  \n", padr("browser-automation", w), description));
    s.push_str("\nFor more info, run any command with the `--help` flag:\n");
    for n in &names {
        s.push_str(&format!("  browser-automation {n} --help\n"));
    }
    s.push_str("\nOPTIONS:\n  -h, --help             Display this help message\n  -v, --version          Display this version\n\n");
    s
}
