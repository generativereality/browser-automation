# browser-automation

**Let many Claude Code sessions share one signed-in Chrome, each in its own tab,
without stealing your screen.**

It runs its own Chrome, apart from your everyday one. Sign in there once: cookies
and extensions (password managers, etc.) survive across runs, so agents work in
those sites from then on.
Each session gets its own background tab, so parallel agents never fight over
one active tab and never pull focus from you.

It is a CLI for AI agents (built for Claude Code, usable anywhere) that drives
**one shared headed Chrome** with a **persistent profile** over
**per-target Chrome DevTools Protocol**. No MCP server. Every
command is a fresh process that connects to a single tab, acts, and exits;
between commands only Chrome and the small broker in front of it keep running.

## Why

Driving a shared Chrome the usual way (Playwright's `connectOverCDP`, or an MCP
server holding a browser object) has three recurring failures:

1. **It wedges.** `connectOverCDP` enumerates *every* target on connect; one
   stuck iframe/worker or a pile of open tabs hangs the whole handshake.
2. **It can't run in parallel.** All sessions share one "active tab"; concurrent
   agents fight over it and steal each other's (and the user's) focus.
3. **The process dies.** When an MCP server's connection drops or Chrome
   restarts, the client needs a reconnect/restart.

This CLI fixes all three by talking **per-target CDP** from a fresh process per
command:

- Each command connects to one tab — no whole-browser enumeration, so target
  count never wedges it.
- Chrome listens on **no debugging port**. It runs with `--remote-debugging-pipe`
  behind a small broker that `launch` starts, reachable only by your OS user: a
  0600 socket in a 0700 folder (macOS, Linux), or a named pipe whose random name
  only your user can read (Windows). Login contexts get a broker each. A port
  has no authentication, so any program on the computer could drive a browser
  that listens on one.
- Each session owns one tab by name (`-s <name>`); commands only touch that tab.
  New tabs open in the background and the CLI never activates/foregrounds a tab,
  so parallel sessions and the user never collide.
- Nothing persists but that Chrome, its broker and a tiny per-session file. Chrome
  restarts? The next `goto` recreates the tab (sessions self-heal).

## Install

One native file, under 1 MB (0.86 MB on Apple Silicon), no Node or npm needed
([benchmarks and comparison](https://generativereality.dev/browser-automation/?ref=readme)):

```bash
curl -fsSL https://raw.githubusercontent.com/generativereality/browser-automation/master/install.sh | bash
browser-automation launch     # start this user's Chrome (idempotent)
browser-automation doctor     # verify (incl. renderer capacity)
```

The script picks the file for your computer (macOS or Linux, arm64 or x64),
checks it against the release's `SHA256SUMS` and puts it in `~/.local/bin`
(`BROWSER_AUTOMATION_INSTALL_DIR` to choose another folder). Or download it
yourself from the [latest release](https://github.com/generativereality/browser-automation/releases/latest):
`browser-automation-<darwin|linux>-<arm64|x64>.tar.gz`, or
`browser-automation-win32-<x64|arm64>.zip` on Windows. Either way it needs
Google Chrome.

With npm instead (the same CLI, running on Node 22+):

```bash
npm install -g @generativereality/browser-automation
```

How it compares with Playwright CLI and agent-browser on size, speed and memory:
[bench/](bench/README.md).

Claude Code skill (so the agent knows how to use it):

```bash
mkdir -p .claude/skills/browser/references
base=https://raw.githubusercontent.com/generativereality/browser-automation/master/skills/browser
for f in SKILL.md references/input-and-forms.md references/renderer-health.md references/contributing.md; do
  curl -fsSL "$base/$f" -o ".claude/skills/browser/$f"
done
```

The skill is `SKILL.md` plus the `references/` files it points to for the long
troubleshooting and hard cases; copy all of them.

…or install the plugin from the marketplace:

```bash
/plugin marketplace add generativereality/plugins
/plugin install browser-automation@generativereality
```

### Single-file executable (no Node needed)

To ship the CLI inside another app without Node or npm, build it into one
self-contained executable per platform with [Bun](https://bun.sh):

```bash
npm ci
npm run build:bin                         # all targets, into dist-bin/
bash scripts/build-binaries.sh darwin-arm64   # or only the ones named
```

Targets: `darwin-arm64`, `darwin-x64`, `linux-x64`, `linux-arm64`,
`windows-x64`. Each file is the whole CLI (about 60 MB on macOS, 95 MB on Linux,
110 MB on Windows, nearly all of it the Bun runtime) and behaves like the npm
install: it starts its own broker and carries the launch script inside it. It
does not check npm for updates; whoever ships it updates it.

## Apps that use it

These apps work in your browser through browser-automation:

<table>
<tr>
<td align="center" width="25%"><a href="https://agentherder.com"><img src="docs/apps/agentherder.com.png" width="56" height="56" alt=""><br><b>Agent Herder</b></a></td>
<td align="center" width="25%"><a href="https://revenuemag.net"><img src="docs/apps/revenuemag.net.png" width="56" height="56" alt=""><br><b>Revenue Magnet</b></a></td>
<td align="center" width="25%"><a href="https://therevenueassistant.com"><img src="docs/apps/therevenueassistant.com.png" width="56" height="56" alt=""><br><b>The Revenue Assistant</b></a></td>
<td align="center" width="25%"><a href="https://rememberthis.ai"><img src="docs/apps/rememberthis.ai.png" width="56" height="56" alt=""><br><b>Remember This</b></a></td>
</tr>
<tr>
<td align="center"><a href="https://mytranscriber.app"><img src="docs/apps/mytranscriber.app.png" width="56" height="56" alt=""><br><b>My Transcriber</b></a></td>
<td align="center"><a href="https://mindmy.money"><img src="docs/apps/mindmy.money.png" width="56" height="56" alt=""><br><b>Mind My Money</b></a></td>
<td align="center"><a href="https://clerkai.eu"><img src="docs/apps/clerkai.eu.png" width="56" height="56" alt=""><br><b>Clerk.AI</b></a></td>
<td align="center"><a href="https://atyourservice.ai"><img src="docs/apps/atyourservice.ai.png" width="56" height="56" alt=""><br><b>At Your Service</b></a></td>
</tr>
</table>

## Usage

Page commands pick a tab with a selector (precedence `-t` > `-m` > `-s`):

- `-m <substr>` — any open tab whose **URL or title** contains the substring
  (errors if ambiguous; `--first` to take the first). Drives tabs the user or
  another flow already opened — no setup.
- `-t <targetId>` — an exact tab (from `list`).
- `-s <name>` — a saved **session** bookmark (default `$BAC_SESSION`, else `default`).

A fourth selector, `-F <substr>`, is orthogonal — it descends **into** a tab,
to a **cross-origin child iframe** (OOPIF) whose URL/title contains the
substring (e.g. `-F js.stripe.com` to fill Stripe Elements). OOPIFs are
first-class CDP targets, so every page command (`snapshot`/`click`/`fill`/
`read`/`eval`) works inside them. Same-origin iframes aren't separate targets —
they're already reachable from the parent page, no `-F`. Discover frames with
`list --frames`; an ambiguous `-F` errors (narrow it, use `-t <iframeTargetId>`,
or `--first`).

Sessions are optional bookmarks, not locks — there's no one-session-one-tab rule.

```bash
# Session workflow (creates + remembers a tab)
browser-automation goto -s work https://app.example.com/login
browser-automation snapshot -s work          # -> e1, e2, e3 … refs
browser-automation fill -s work e1 "user@example.com"
browser-automation fill -s work e2 "secret" --submit
browser-automation snapshot -s work          # re-snapshot after the DOM changes
browser-automation read -s work '.account-balance'

# Drive a tab that's already open — by URL/title substring, no session needed
browser-automation list                       # see every tab: id, title, url
browser-automation read -m nordnet '.balance'
browser-automation bind -s bank -m nordnet    # …or adopt it into a session
```

| Command | What it does |
|---|---|
| `launch [--status]` | Start this user's headed Chrome (idempotent) |
| `doctor` | Diagnose Node, Chrome, targets, sessions — and **renderer capacity** (a browser that can no longer launch renderers passes every other check) |
| `gc` | Prune stale session bookmarks and dead tabs (`--dry` to preview, `--orphans` to also close unclaimed live tabs). `gc --unused` judges every tab instead: closes only tabs this CLI opened for an agent that has ended and nobody used for `--idle` (default 2h), with nothing typed in them, and lists the rest as *keep* or *ask* |
| `list` | List sessions and every open tab (id, title, url). `--mine`: only the tabs this agent opened |
| `close --mine` | Close every tab this agent opened, never one it found open — the step to run when an agent is done |
| `new -s <s> [--context <name>] [url]` | Open a background tab for a session; `--context` opens it in a named login context — a separate Chrome with its own profile and window, for a second account next to your own (started on demand) |
| `context [stop <name> \| forget <name> [--delete-profile]]` | List login contexts and whether their Chrome is running; quit one; remove one (its profile only with `--delete-profile`) |
| `goto (-s\|-m\|-t) <url>` | Navigate (session tab created if needed) |
| `bind -s <name> (-m\|-t)` | Adopt an already-open tab into a session |
| `snapshot (-s\|-m\|-t)` | List interactive elements with refs (`e1`, `e2`, …) |
| `click (-s\|-m\|-t) <ref>` | Click an element by ref |
| `fill (-s\|-m\|-t) <ref> <value> [--submit]` | Type into a field by ref |
| `read (-s\|-m\|-t) [selector]` | Print page text (or a CSS selector's text) |
| `eval (-s\|-m\|-t) <js>` | Evaluate a JS expression in the tab (escape hatch) |
| `focus (-s\|-m\|-t) [--raise]` | Make the tab report itself focused + visible, for pages that defer work while hidden (rendering, polling, charts, video). Quiet by default — no window moves; `--raise` genuinely brings it to the front and **takes the screen** |
| `download (-s\|-m\|-t) (--click <ref>\|--url <href>)` | Capture a file/CSV download, wait for completion, print the path |
| `setfiles (-s\|-m\|-t) <ref> <path…>` | Set files on a known `<input type=file>` by ref (fires input/change) |
| `upload (-s\|-m\|-t) --click <ref> <path…>` | Upload via a button that opens a file chooser (transient/custom inputs) |
| `drop (-s\|-m\|-t) [--js] <ref> <path…>` | Drop file(s) onto a drag-and-drop zone by ref (trusted CDP drag by default; `--js` for a synthetic drop) |
| `network (-s\|-m\|-t) [--reload\|--click\|--nav] [--filter --headers --body]` | Capture network requests (find the API, headers, response bodies) |
| `screenshot (-s\|-m\|-t) [--full] [-o path]` | Save a PNG screenshot (viewport or full page) |
| `close (-s\|-m\|-t) [--tab]` | Forget the session (tab stays open); `--tab` also closes the browser tab |

## How refs work

`snapshot` stamps `data-ba-ref="eN"` onto each interactive element and prints the
list. Because each invocation is a separate process with no shared memory, the
ref table can't live in the CLI — it lives in the page. `click e7` just does
`querySelector('[data-ba-ref="e7"]')`. **Re-snapshot after any DOM change**, the
same one-action-per-snapshot rule as Playwright refs.

## Notes & limits

- **Values are plain POSIX argv.** A positional such as `fill`'s value may contain
  anything — `--force`, a markdown `---` rule, newlines — as long as the shell
  hands it over as one element (quote it). Only an element that *begins* with a
  dash and looks like an option (`--force`, `-5`) is read as one; to pass such a
  value literally, end option parsing with `--`: `fill -t <id> -- e3 "--force"`.
  An unknown option is an error that names the offending element.
- Interactions are **JS-dispatched** (`element.click()`, native value setter +
  `input`/`change`), which works on background tabs (native CDP mouse events do
  not reliably reach a non-foreground tab in headed Chrome). Synthetic events are
  not `isTrusted`, so a few hard anti-bot/payment flows may reject them.
- `read`/`snapshot` see the page + same-origin frames. A **cross-origin iframe**
  is its own CDP target — reach it with `-F <substr>` (or `-t <iframeTargetId>`
  from `list --frames`); every page command then runs inside that frame.
- **File upload** has two entry points (Playwright's two paths). For a static
  `<input type=file>` you can snapshot, use `setfiles <ref> <path…>`. For a custom
  "attach" button that opens a native file chooser — and reads a *transient* input
  that only exists during the chooser (App Store Connect's "Attach File", many
  React dropzones) — use `upload --click <ref> <path…>`: it intercepts the chooser
  and sets files on whatever input Chrome opens. Setting the static input via JS
  won't work there; the button uses its own throwaway input. `upload` judges
  success by the `change` event (reports "delivered"), since apps reset the input
  to 0 after consuming the file — so `files=0` afterward is normal. **Verify by
  re-snapshot/screenshot and don't blindly retry:** the file may stage as a row in
  an attachment *list* (not a single chip), and each successful run adds another
  attachment, so retrying can silently create duplicates.
- **Drag-and-drop upload** is a third path, for zones with no `<input type=file>`
  at all — a `drop` listener reading `e.dataTransfer.files` (vocalremover-style
  audio tools, many image/video drop zones). `drop <ref> <path…>` fires a
  genuinely-**trusted** CDP drag (`Input.dispatchDragEvent`) carrying the real
  files from disk: it force-fronts the tab (bringToFront + focus emulation +
  active lifecycle, so the renderer reports focused+visible even when the Chrome
  window is occluded), waits for the zone to be actionable, then
  dragEnter→dragOver→drop — same discipline as `click --trusted`. The force-front
  matters because drop-zone uploaders often act only inside a **user activation**,
  which CDP input can't grant on a tab the renderer considers `hidden`
  (vocalremover.org is the canonical case). `--js` instead dispatches a synthetic
  (isTrusted=false) `DataTransfer` drop without force-fronting/stealing focus, for
  zones that accept synthetic events. The `<ref>` is any snapshot element over the
  drop region — the drop bubbles to the zone/document handler, so a heading or
  button inside the zone works even when the zone div itself isn't
  snapshot-interactive. After dropping, confirm with `read`/`screenshot` and pull
  the result (often a `download --url` endpoint).
- `launch` works on macOS, Linux and Windows (on Windows it needs only Node; set
  `BROWSER_AUTOMATION_CHROME` if `chrome.exe` is somewhere unusual). Anywhere else, start Chrome with
  `--remote-debugging-port=<your port> --user-data-dir="<profile>"` — `browser-automation doctor` prints the port.

Any command takes `--context <name>` (or `BAC_CONTEXT=<name>`) to act on a login
context's Chrome instead of your own; a session opened in a context follows it
without the flag. A new context starts with the automation
profile's extensions (a password manager stays signed in) but none of its site
logins, and is not signed in to Chrome; `--full-copy` takes the logins too and
`--empty-profile` takes nothing. Your ordinary Chrome profile is never copied.
Each context's window gets its own colour. To keep a whole project in one
context, set `BAC_CONTEXT` in the env of that project's Claude settings.

## Environment

- `BROWSER_AUTOMATION_PORT` — the debugging port, used only with
  `BROWSER_AUTOMATION_CDP` and to find a Chrome of yours from before the move to
  the pipe (`launch --restart` switches it over). **Defaults to one per user**,
  not one per machine: `127.0.0.1` is machine-wide and CDP has no
  authentication, so a single shared port means the first account to launch owns
  it and every other account's automation silently drives *that* account's
  browser — same-looking page loads, in somebody else's signed-in session.
  **Run `browser-automation port` for yours** — the number is derived from your
  uid, and this file deliberately does not restate the formula: prose that
  repeats a rule is a copy of it, and goes stale the same way code does.
  `doctor` prints it too, and warns if another user holds it.
- `BROWSER_AUTOMATION_CDP` — HTTP(S) DevTools discovery base URL, such as
  `http://127.0.0.1:9223` for a browser you started separately. The CLI adds
  `/json/version` and `/json/list` to this base. Supply the base without a
  trailing slash or a `/json` path. A browser-level `ws://` or `wss://` URL
  requires a direct-attach client, such as Playwright. See
  [Cloudbrowser’s direct CDP setup](https://cloudbrowser.tv/docs/connections)
  for an example of that connection type. Keep authenticated endpoints out
  of bug reports and shared logs.
- `CHROME` / `BROWSER_AUTOMATION_CHROME` — the Chrome executable `launch` starts, when it is not in a standard place. Otherwise: macOS `/Applications` then `~/Applications`; Windows Program Files then `%LOCALAPPDATA%`; Linux `google-chrome`/`chromium` on PATH. `doctor` shows which.
- `BROWSER_AUTOMATION_PROFILE` — Chrome profile dir for `launch`. Default `~/.browser-automation/chrome-profile`; a profile still at the old location inside Chrome's own folder is moved there on launch (`browser-automation profile --migrate` to do it by hand).
- `BAC_SHOW_TAB=1` — `--show` on every `goto`/`new`: select the tab in its window when the automation Chrome is already in front (never raises Chrome over another app). macOS and Windows.
- `BAC_SESSION` — default session name for page commands.
- `BAC_TIDY` — what `new` and `goto` tidy in passing, at most once an hour: `close` (default) closes tabs this CLI opened whose agent has ended and that were idle for 2 hours, unless something is typed in them, they are showing in a window, they were raised for the person (`focus --raise`), or they are local files, and freezes its other tabs that have been idle for 30 minutes, until their next command or until someone selects them; `rest` only freezes; `off` does neither. A tab you opened yourself is never closed. Closed tabs are listed in `~/.browser-automation/closed-tabs.jsonl`.
- `BAC_OWNER` / `BAC_OWNER_PID` — who is running the command, for `list --mine`, `close --mine` and `gc --unused`. Claude Code's own `CLAUDE_CODE_SESSION_ID` / `CLAUDE_PID` are used when these are unset. The record of who opened which tab is kept in `~/.browser-automation/tabs/`.
- `BAC_CONTEXT_SEED` — how a login context is seeded when it is created without `--empty-profile` or `--full-copy`: `empty`, `extensions` (the default) or `full`. Use `empty` with a `BAC_CONTEXT` that names a test context, so it never takes the automation profile's extensions (a password manager among them).
- `BROWSER_AUTOMATION_ALLOWLIST` — a directory of site allowlists; see [Site allowlist](#site-allowlist). Unset, nothing is checked.
- `BROWSER_AUTOMATION_SCRUB=off` — print page content without masking credentials; see [Credential scrubbing](#credential-scrubbing). On by default, and always on in a guarded context.

## Site allowlist

With `BROWSER_AUTOMATION_ALLOWLIST` set to a directory, each Chrome enforces the
file named after its login context, `<context>.json`, or `default.json` for your
own automation Chrome:

```json
{
  "sites": [
    { "site": "app.example.com", "mode": "interact", "reason": "the system under test" },
    { "site": "*.docs.example.com", "mode": "read" },
    { "site": "mail.example.com", "mode": "interact", "screenshot": false },
    { "site": "localhost", "mode": "interact" },
    { "site": "file:", "mode": "read" }
  ]
}
```

- **Loading a page:** Chrome may load a page only from a listed site. The broker
  that holds Chrome's DevTools pipe attaches to every tab as it opens and pauses
  each top-level document request, so a load to an unlisted site fails in the
  browser, however it started: `goto`, a click, a script, a redirect. Blocked
  loads are written to `allowlist.log` beside the broker's state file. `goto` and
  `new` refuse an unlisted site up front, with the reason.
- **Acting on a page:** `click`, `fill`, `key`, `eval`, `upload`, `setfiles`,
  `drop` and `download` run only on a site listed `interact`. On a site listed
  `read`, use `read`, `snapshot` or `screenshot`. `read` means the CLI will not
  act there, not that nothing can write to that site: a script run with `eval` on
  an `interact` page can still send requests to any site, because only page
  loads are judged, not the requests a page makes.
- **The broker's list decides.** While a broker enforces a list, every command
  checks against that file (recorded as `allowlist` in its `broker.json`), and its
  own `BROWSER_AUTOMATION_ALLOWLIST` is ignored. So a command can't skip the check
  by unsetting the variable, or read another checkout's list from another
  directory. With no guarding broker, the variable decides.
- **Tabs open before the guard:** a tab Chrome opened before the guard was on, such
  as a restored session, was not judged when it loaded. When the broker turns the
  guard on, it closes any such tab whose site the list does not allow, and logs it.
- **Fails closed:** a directory with no file for the Chrome in use, or a file
  that does not parse, refuses every site. Pages with no network origin
  (`about:blank`, `data:`, `blob:`, Chrome's error page) are always allowed.
- **When it applies:** the guard on page loads is set when Chrome starts, so set
  the variable before `launch`, and restart a running Chrome to pick it up. The
  file itself is re-read when it changes.
- **A relative directory** is taken from the current directory, so a project can set it once for everyone, for example `.claude/browser-allowlist` in its Claude settings. The broker resolves it when Chrome starts and keeps that path while Chrome runs, so restart Chrome if that directory goes away.
- **`site`:** a host name, `*.` plus a domain for its subdomains (not the domain
  itself), `*` for every http(s) site, or `file:` for local files. Ports are
  ignored, and the first matching entry wins, so list exceptions before a `*`.
  `*` suits a Chrome with no logins in it, where the risk of loading any site is low.
- **`"screenshot": false`** on an entry refuses `screenshot` on that site. Credential
  masking works on text, and a screenshot is pixels, so on a page that can show a
  credential (mail, chat) read it with `read` or `snapshot` instead.
- **Frames inside a page** are not judged separately: the page that holds them was.

### Guarded contexts

`browser-automation context guard <name>` marks a login context that is signed in
to work systems. From then on:

- its Chrome starts only with a site allowlist: with `BROWSER_AUTOMATION_ALLOWLIST`
  unset, `launch` and the broker refuse to start it, so a launch from another
  directory or another project can't run it unguarded;
- its credential masking can't be turned off: `BROWSER_AUTOMATION_SCRUB=off` is ignored.

`context` lists it as `guarded`. Nothing in the CLI clears the mark; `context forget`
and making the context again is the way back.

**The limit:** anything your OS user can change, a process running as you can
change too, including the list file and this CLI. The list guards against
accidents and against a page that misleads an agent, not against a determined
person at the keyboard. Keep the list in a repository and change it by review,
so a change is seen.

## Credential scrubbing

Everything a command prints goes into the agent's session, its transcript and the
model provider's traffic. So before anything is printed, the CLI masks what looks
like a credential as `[redacted: <kind>]`:

- private-key blocks, AWS access keys, GitHub, Slack, Stripe and Google API keys,
  and JSON Web Tokens;
- the value after `Bearer`, and a long value right after a label such as
  `password`, `secret`, `token` or `api key` (the label is kept);
- the value of a password field: never shown by `snapshot` or `fill`, and masked
  wherever it turns up in an `eval` result.

It is on by default; `BROWSER_AUTOMATION_SCRUB=off` turns it off for a person
debugging their own page, except in a guarded context. **What it can't promise:** a password written in plain
words in an ordinary sentence is not caught, a harmless string shaped like a key
is masked too, and screenshots are pixels and are not touched (a site can refuse them: `"screenshot": false` in its allowlist entry). It reduces
accidental reading; it is not a guarantee.

## License

MIT — see [`LICENSE`](LICENSE).
