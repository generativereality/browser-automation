// browser-automation, Rust port of src/index.ts + src/commands/index.ts: one
// self-contained binary per platform, no Node or Bun runtime.
//
// No update notice. The npm CLI runs update-notifier, whose advice is
// `npm install -g`; a binary is updated by whoever ships it (as with the
// bun-built binary, src/binary.ts), so there is nothing to check or say here.

mod allowlist;
mod args;
mod broker;
mod cdp;
mod commands;
mod ctx;
mod dom;
mod launch;
mod out;
mod renderer;
mod resolve;
mod specs;
mod store;
mod tabs;
mod tidy;
mod util;
#[cfg(windows)]
mod win;
mod winlaunch;
mod ws;

fn main() {
    #[cfg(windows)]
    win::keep_std_handles_to_ourselves();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(argv));
}

fn run(argv: Vec<String>) -> i32 {
    // No subcommand: the default command lists, unless asked for help/version.
    let Some(sub) = argv.first().cloned() else {
        return finish(commands::list(&args::Parsed::default()));
    };
    if sub == "--help" || sub == "-h" {
        let specs: Vec<(&str, args::CmdSpec)> = specs::ORDER.iter().map(|(a, c)| (*a, specs::get(c).unwrap())).collect();
        let refs: Vec<(&str, &args::CmdSpec)> = specs.iter().map(|(a, s)| (*a, s)).collect();
        out::write_out(&args::render_root_help(&refs, specs::DESCRIPTION));
        return 0;
    }
    if sub == "--version" || sub == "-v" {
        out::write_out(&format!("{}\n", commands::VERSION));
        return 0;
    }
    // Which Chrome: the user's own, or a login context's. Takes `--context` out of argv.
    let rest = match ctx::select_context(&sub, &argv[1..]) {
        Ok(r) => r,
        Err(e) => {
            out::write_err(&format!("Error: {e}\n"));
            return 1;
        }
    };
    let Some(name) = specs::canonical(&sub) else {
        out::write_err(&format!("Command not found: {sub}\n"));
        return 1;
    };
    let spec = specs::get(name).unwrap();
    let parsed = match args::parse(&sub, &rest, &spec) {
        Ok(p) => p,
        Err(e) => {
            out::write_err(&format!("{e}\n"));
            return 1;
        }
    };
    if parsed.flag("help") {
        out::write_out(&args::render_help(&spec));
        return 0;
    }
    if parsed.flag("version") {
        out::write_out(&format!("{}\n", commands::VERSION));
        return 0;
    }
    args::validate(&spec, &parsed);
    let r = match name {
        "new" => commands::new(&parsed),
        "goto" => commands::goto(&parsed),
        "snapshot" => commands::snapshot(&parsed),
        "click" => commands::click(&parsed),
        "key" => commands::key(&parsed),
        "fill" => commands::fill(&parsed),
        "read" => commands::read(&parsed),
        "focus" => commands::focus(&parsed),
        "eval" => commands::eval(&parsed),
        "cdp" => commands::cdp_cmd(&parsed),
        "download" => commands::download(&parsed),
        "setfiles" => commands::setfiles(&parsed),
        "upload" => commands::upload(&parsed),
        "drop" => commands::drop(&parsed),
        "network" => commands::network(&parsed),
        "screenshot" => commands::screenshot(&parsed),
        "list" => commands::list(&parsed),
        "close" => commands::close(&parsed),
        "bind" => commands::bind(&parsed),
        "launch" => commands::launch(&parsed),
        "doctor" => commands::doctor(&parsed),
        "gc" => commands::gc(&parsed),
        "port" => commands::port(&parsed),
        "profile" => commands::profile(&parsed),
        "broker" => commands::broker(&parsed),
        "context" => commands::context(&parsed),
        _ => Err(format!("Command not found: {sub}")),
    };
    finish(r)
}

/// An error that escapes a command: its message on stderr, exit 1 (run().catch in index.ts).
fn finish(r: util::R<()>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            out::write_err(&format!("{e}\n"));
            1
        }
    }
}
