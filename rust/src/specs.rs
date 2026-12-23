// Every command's arguments and help text, as declared in src/commands/*.ts.

use crate::args::{b, n, p, s, Arg, CmdSpec};

pub const DESCRIPTION: &str = "Let many Claude Code sessions use your own signed-in Chrome at once, each in its own tab, without stealing your screen. Daemonless CLI over per-target CDP: persistent profile and extensions, no MCP server, nothing long-lived to crash.";

const SHOW: &str = "Make this the SELECTED tab in its Chrome window, so someone watching Chrome sees it — only when the automation Chrome is already the frontmost app, so it never brings Chrome over another app. Default on with BAC_SHOW_TAB=1.";

fn target_args() -> Vec<Arg> {
    vec![
        s("session", Some('s'), "Saved session name (default: $BAC_SESSION or \"default\")"),
        s("match", Some('m'), "Target an existing tab whose URL or title contains this substring"),
        s("target", Some('t'), "Target an exact tab by CDP targetId"),
        b("first", None, "If --match (or --frame) is ambiguous, use the first match instead of erroring"),
        s("frame", Some('F'), "Descend into a CROSS-ORIGIN child iframe (OOPIF) whose URL or title contains this substring, and run the command against that frame instead of the page (e.g. -F js.stripe.com to fill Stripe Elements). Out-of-process iframes are first-class CDP targets, so snapshot/click/fill/read/eval all work inside them. Same-origin iframes are NOT separate targets — already reachable from the parent page, no -F needed. Discover frames with `list --frames`. An ambiguous substring errors (use a more distinctive substring, an exact `-t <iframeTargetId>`, or --first)."),
    ]
}

fn with_target(extra: Vec<Arg>) -> Vec<Arg> {
    let mut v = target_args();
    v.extend(extra);
    v
}

fn spec(name: &'static str, desc: &str, args: Vec<Arg>) -> CmdSpec {
    CmdSpec { name, desc: desc.into(), args }
}

/// The subcommand map, in the TS order (aliases included, as gunshi lists them).
pub const ORDER: &[(&str, &str)] = &[
    ("new", "new"),
    ("goto", "goto"),
    ("snapshot", "snapshot"),
    ("snap", "snapshot"),
    ("click", "click"),
    ("key", "key"),
    ("fill", "fill"),
    ("read", "read"),
    ("focus", "focus"),
    ("eval", "eval"),
    ("cdp", "cdp"),
    ("download", "download"),
    ("setfiles", "setfiles"),
    ("upload", "upload"),
    ("drop", "drop"),
    ("network", "network"),
    ("screenshot", "screenshot"),
    ("shot", "screenshot"),
    ("list", "list"),
    ("ls", "list"),
    ("close", "close"),
    ("bind", "bind"),
    ("launch", "launch"),
    ("doctor", "doctor"),
    ("gc", "gc"),
    ("prune", "gc"),
    ("port", "port"),
    ("profile", "profile"),
    ("broker", "broker"),
    ("context", "context"),
];

pub fn canonical(sub: &str) -> Option<&'static str> {
    ORDER.iter().find(|(a, _)| *a == sub).map(|(_, c)| *c)
}

pub fn get(name: &str) -> Option<CmdSpec> {
    let home_dl = crate::util::ps(&crate::util::home_dir().join(".browser-automation").join("downloads"));
    Some(match name {
        "new" => spec("new", "Open a fresh background tab for a session (does not steal focus). Optional positional: URL (default: about:blank)", vec![
            s("session", Some('s'), "Session name (default: $BAC_SESSION or \"default\")"),
            b("force", Some('f'), "Open a new tab even if the session already has one"),
            b("show", None, SHOW),
        ]),
        "goto" => spec("goto", "Navigate a tab to a URL. Targets a session tab (created if needed), or an existing tab via -m/-t", with_target(vec![
            p("url", "URL to navigate to"),
            b("show", None, SHOW),
        ])),
        "snapshot" => spec("snapshot", "List interactive elements with refs (e1, e2, …) for click/fill", with_target(vec![b("json", None, "Output raw JSON")])),
        "click" => spec("click", "Click an element by ref (from the latest snapshot)", with_target(vec![
            p("ref", "Element ref, e.g. e7"),
            b("trusted", None, "Dispatch a real, genuinely-trusted CDP mouse click (Input.dispatchMouseEvent) at the element instead of the default JS-dispatched pointer + mouse sequence and el.click(). The default needs no focus and already drives Radix/headless-UI triggers and items; use this only for widgets that check isTrusted. Makes the renderer treat the tab as focused+visible and WAITS until it reports so (CDP input no-ops on a backgrounded tab) — without selecting the tab in its window, so the person's own tab keeps their typing, then waits for the element to be actionable (stable position + unoccluded hit-test) before pressing — mirroring Playwright. Canonical case: artdeco dropdown menu items (LinkedIn More→Connect), which demand isTrusted and animate in, so a default click, or an immediate trusted click on stale coordinates, only highlights them without firing."),
        ])),
        "key" => spec("key", "Press one key on an element by ref: focus it, then dispatch keydown + keyup (Enter, Escape, ArrowDown, Space, a character…), without bringing the tab to the front", with_target(vec![
            p("ref", "Element ref, e.g. e7"),
            p("key", "An event.key name: Enter, Escape, Tab, ArrowDown, Space, or one character"),
        ])),
        "fill" => spec("fill", "Type a value into an input/textarea/contenteditable by ref", with_target(vec![
            b("submit", None, "Submit the form after filling (requestSubmit / Enter)"),
            b("native", None, "Use CDP Input.insertText for trusted keyboard events. Slower than the default JS-dispatched path, but reaches controlled React forms (RHF / Final Form / Formik Controller) that ignore synthetic input events."),
            b("verify", None, "After filling, re-read the field and warn if its DOM value diverges from the value passed, or if React's internal _valueTracker still holds the old value (signals controlled-form state stickiness — the next submit will serialize stale data)."),
            p("ref", "Element ref, e.g. e3"),
            p("value", "Value to type"),
        ])),
        "read" => spec("read", "Print visible text of the page. Optional positional: a CSS selector (default: whole body)", target_args()),
        "focus" => spec("focus", "Make a tab report itself focused + visible, so pages that defer work while hidden (rendering, polling, charts, video) behave as if watched. Quiet by default — no window moves, the operator keeps their frontmost app, and their window keeps showing its own tab. Add --raise to genuinely bring the tab to the front, which DOES take the screen.", with_target(vec![
            b("raise", Some('r'), "Also bring the tab to the front for real (Target.activateTarget). This takes the operator's screen — Chrome comes forward over whatever they are using. Only for when a person needs to see the tab."),
        ])),
        "eval" => spec("eval", "Evaluate a JS expression in the tab and print the result (power-user escape hatch)", with_target(vec![p("expr", "JS expression to evaluate")])),
        "cdp" => spec("cdp", "Send one Chrome DevTools Protocol call and print its result as JSON: to a tab (-s/-m/-t, or -F for a cross-origin iframe) or, with --browser, to the browser. The supported way for a script to reach CDP now that there is no debugging port. With BROWSER_AUTOMATION_ALLOWLIST set, it obeys the same site rules as the other commands. Positionals: METHOD (Domain.method) and optional JSON params (\"-\" reads them from stdin). Example: browser-automation cdp -s work Runtime.evaluate '{\"expression\":\"document.title\",\"returnByValue\":true}'", with_target(vec![
            b("browser", None, "Send to the browser target instead of a tab (Target.*, Browser.*)"),
        ])),
        "download" => spec("download", "Capture a file download (e.g. a CSV export): trigger it with --click <ref> or --url, wait for completion", with_target(vec![
            s("click", None, "Ref of the element to click to start the download (e.g. e42)"),
            s("url", None, "Direct download URL to fetch (via an <a download> click in the page)"),
            s("dir", Some('d'), &format!("Directory to save into (default: {home_dl})")),
            n("timeout", "Max ms to wait for completion (default 30000)"),
        ])),
        "setfiles" => spec("setfiles", "Set files on a known <input type=file> by ref (fires input/change). For a custom \"attach\" button that opens a file chooser, use `upload` instead.", with_target(vec![
            p("ref", "Ref of the <input type=file> (run snapshot first)"),
            p("files", "One or more file paths (absolute, or resolved from cwd)"),
        ])),
        "upload" => spec("upload", "Upload via a button that opens a file chooser: intercept the chooser, click --click <ref>, set files on the input Chrome opens. Handles transient/custom inputs (App Store Connect \"Attach File\", React dropzones).", with_target(vec![
            s("click", None, "Ref of the trigger (button/link) that opens the file chooser (e.g. e42)"),
            n("timeout", "Max ms to wait for the chooser to open (default 15000)"),
            p("files", "One or more file paths (absolute, or resolved from cwd)"),
        ])),
        "drop" => spec("drop", "Drop local file(s) onto a drop-zone element by ref — for uploaders wired to drag-and-drop (a `drop` listener reading `e.dataTransfer.files`) rather than an <input type=file>. Default fires a genuinely-trusted CDP drag sequence (Input.dispatchDragEvent) carrying the real files from disk: makes the renderer treat the tab as focused+visible (without selecting it in its window), waits for that, waits for the target to be actionable (stable + unoccluded), then dragEnter→dragOver→drop — mirroring `click --trusted`. Use --js for a synthetic (isTrusted=false) DataTransfer drop that does NOT steal focus, for zones that accept synthetic events. For a static <input type=file> use `setfiles`; for a button that opens a file chooser use `upload`.", with_target(vec![
            p("on", "Ref of the drop-zone element (run snapshot first), e.g. e7"),
            p("files", "One or more file paths (absolute, or resolved from cwd)"),
            b("js", None, "Dispatch a synthetic (isTrusted=false) DataTransfer drop instead of the trusted CDP path. Needs no focus emulation. Injects each file's bytes into the page to build the File objects. Use for drop zones that accept synthetic events; falls short on zones that gate on isTrusted."),
        ])),
        "network" => spec("network", "Capture network requests in a tab (find the API behind a page, headers, bodies)", with_target(vec![
            s("filter", None, "Only show requests whose URL contains this substring"),
            n("duration", "Capture window in ms (default 6000)"),
            b("reload", None, "Reload the page to capture its requests"),
            s("click", None, "Click this ref to trigger, then capture"),
            s("nav", None, "Navigate to this URL to trigger, then capture"),
            b("all", None, "Include all resource types (default: XHR/Fetch/Document/WS only)"),
            b("body", None, "Fetch response bodies for the shown requests"),
            b("headers", None, "Show request + response headers for the shown requests"),
            b("json", None, "Output raw JSON"),
        ])),
        "screenshot" => spec("screenshot", "Save a PNG screenshot of a tab (--full for the whole page; --viewport 390x844@3 --mobile for a phone-sized one)", with_target(vec![
            s("out", Some('o'), "Output file path (default: ~/.browser-automation/screenshots/<ts>.png)"),
            b("full", None, "Capture the full scrollable page, not just the viewport"),
            s("viewport", None, "Render the page at this size for the shot: WIDTHxHEIGHT or WIDTHxHEIGHT@SCALE in CSS pixels, e.g. 390x844@3 for a phone. Only for this capture; the tab keeps its window size afterwards"),
            b("mobile", None, "With --viewport: render as a phone (mobile viewport and touch), so mobile CSS and layouts apply"),
            b("reload", None, "With --viewport: load the page again at that size first, for pages that pick their layout in script at load time"),
        ])),
        "list" => spec("list", "List sessions and every open tab (with targetId + title) so you can pick -m/-t. Add --frames to also list cross-origin child iframes (OOPIFs) addressable with -F/-t.", vec![
            b("json", None, "Output raw JSON"),
            b("all", None, "Also list stale session bookmarks (tabs that no longer exist), instead of just counting them"),
            b("frames", None, "Also list cross-origin child iframes (OOPIFs) — their targetIds/URLs let you drive Stripe Elements, embedded SSO widgets, etc. via -F <substr> or -t <id>."),
            b("mine", None, "Only the tabs THIS agent opened (new, or goto -s that had to open one): the ones to close with `close --mine` when done. Never lists a tab it found open. Identity: $BAC_OWNER or Claude Code's session id."),
        ]),
        "close" => spec("close", "Forget a session binding (tab stays open by default). Pass --tab to also close the browser tab", with_target(vec![
            b("tab", None, "Also close the actual browser tab (destructive; off by default)"),
            b("mine", None, "Close every tab THIS agent opened (see `list --mine`) and forget their sessions: the step to run when your work is done. Never closes a tab you found open or adopted with bind/-m/-t."),
            b("dry", None, "With --mine: show what would be closed, change nothing"),
        ])),
        "bind" => spec("bind", "Adopt an already-open tab into a session name (pick it with -m <substr> or -t <id>)", target_args()),
        "launch" => spec("launch", "Start (idempotent) this user's headed Chrome with the persistent profile, and verify it can still make renderers", vec![
            b("status", None, "Only report whether the CDP browser is up (exit 0/1) — reachability, not health"),
            b("restart", None, "Quit this user's running Chrome first, then launch. CLOSES ALL ITS TABS — the only recovery for a browser that can no longer launch renderers (see `doctor`)."),
        ]),
        "doctor" => spec("doctor", "Diagnose the setup: Node, this user's Chrome, targets, sessions", vec![]),
        "gc" => spec("gc", "Clean up stale session bookmarks and dead tabs. Use --dry first; --orphans also closes working tabs no session claims.", vec![
            b("dry", None, "Show what would be removed, change nothing"),
            b("orphans", None, "ALSO close live tabs that no session claims (includes tabs opened by hand — review the --dry output first)"),
            b("sessions", None, "Only prune stale session files; touch no tabs"),
            b("unused", None, "Judge every open tab: close only tabs this CLI opened whose agent has ended and that nobody used for --idle, with nothing typed in them; list the rest as keep or ask (ask = the person may want it: ask them, never close it on a guess). Run with --dry first."),
            s("idle", None, "With --unused: how long unused before a tab counts as idle (default 2h; e.g. 30m, 1d)"),
        ]),
        "port" => spec("port", "Print the CDP port, when this Chrome has one (only with BROWSER_AUTOMATION_CDP). On the pipe, the default since 0.7, there is no port: it exits 3 and names the socket. Use the CLI's commands to drive it", vec![
            b("number", None, "Print the port number this account WOULD use, even on the pipe (for finding a Chrome from before 0.7, and the old launch script). Nothing listens on it"),
        ]),
        "profile" => spec("profile", "Print the Chrome profile directory this user's automation browser uses (one path, for scripts). --migrate moves a profile from the old location inside Chrome's own folder to ~/.browser-automation/chrome-profile, keeping every login.", vec![
            b("migrate", None, "Move the profile out of ~/Library/Application Support/Google/Chrome/ into ~/.browser-automation/chrome-profile. Refuses — and changes nothing — if a Chrome has it open or this process may not move it."),
        ]),
        "broker" => {
            let mut a = vec![s("chrome", None, "Chrome binary"), s("profile", None, "--user-data-dir"), s("log", None, "Chrome's stdout/stderr")];
            for x in a.iter_mut() {
                x.required = true;
            }
            spec("broker", "Internal: hold Chrome's DevTools pipe and serve it on this user's socket. `launch` starts it.", a)
        }
        "context" => spec("context", "Login contexts — a separate Chrome (own profile, own pipe, own window) per extra account, so a second login sits next to your own; opened by `new`/`goto --context <name>`, which start it on demand. `context` lists them; `context stop <name>` quits one; `context forget <name>` removes it (its sessions too), keeping its profile unless --delete-profile. `context guard <name>` marks one signed in to work systems: from then on its Chrome starts only with a site allowlist, and its credential masking cannot be turned off.", vec![
            b("delete-profile", None, "With forget: also delete the context's Chrome profile — its logins and extensions. Not undoable."),
        ]),
        _ => return None,
    })
}
