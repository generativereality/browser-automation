---
name: browser
description: Drive a real browser from the shell via the `browser-automation` CLI — open pages, click, type, fill forms, read text, capture snapshots, all against one shared headed Chrome with a persistent profile (cookies + extensions survive). Per-tab isolated, so many parallel Claude Code sessions can each drive their own tab without interfering. Use whenever you need to interact with a web page (especially behind a login) and there's no CLI or API that already covers the task.
allowed-tools: Bash(browser-automation list:*) Bash(browser-automation snapshot:*) Bash(browser-automation read:*) Bash(browser-automation screenshot:*) Bash(browser-automation doctor:*) Bash(browser-automation port:*)
---

# Browser automation via `browser-automation`

A plain CLI, no MCP server. Every
command is a fresh process that opens a short-lived CDP connection to **one tab**,
acts, and exits. State that must survive between calls lives in two durable
places: the shared Chrome (with the small broker in front of it), and a tiny
per-session file under `~/.browser-automation/sessions/`.

## The model — read this first

- **One shared headed Chrome per USER** with a persistent profile. Cookies,
  logins, and **browser extensions (password managers, etc.) all persist** across
  runs and across Claude Code restarts. The user can watch and complete
  interactive auth in the same window.
- **No debugging port.** Chrome runs with `--remote-debugging-pipe`, held by a
  small broker that `launch` starts, and the CLI reaches it through
  `~/.browser-automation/cdp.sock` (macOS, Linux) or a randomly named pipe
  (Windows) — only this OS user can open either. A debugging port has no
  authentication, so with one open any program on the computer could drive the
  signed-in browser. Login contexts get a broker each. Only `BROWSER_AUTOMATION_CDP` means a port,
  so `port` exits 3 on the pipe (`port --number` prints the unused number).
  With no Chrome installed, `BROWSER_AUTOMATION_EDGE=1` starts Microsoft Edge instead (opt-in).
  For a CDP call the commands don't cover, use `browser-automation cdp METHOD [JSON]` (it obeys the site allowlist).
- **Per-target CDP, not whole-browser.** Each command opens its own connection
  bound to a single tab (over the socket, a CDP session the broker attaches for
  that command and detaches after it). It never does Playwright-style "connect to the whole
  browser and enumerate every target" — so a stuck iframe/worker or a pile of
  open tabs can never wedge it (the failure that made `playwright-cli` time out).
- **Address any tab on demand.** Every page command picks its tab three ways
  (precedence `-t` > `-m` > `-s`):
  - `-m <substr>` — any open tab whose **URL or title** contains the substring
    (errors if ambiguous; `--first` to take the first). This is how you drive
    tabs the user or another flow already opened — no setup needed.
  - `-t <targetId>` — an exact tab (from `browser-automation list`).
  - `-s <name>` — a saved **session** bookmark.
- **Sessions are optional bookmarks, not locks.** `-s <name>` just remembers a
  `targetId` so you don't retype a selector; there's no 1-session-1-tab rule.
  Bind a name to an already-open tab with `bind -s name -m <substr>`. Parallel
  Claude Code sessions stay isolated by *convention* — each drives its own tab
  (its own `-s` name or `-m` match) — but any tab is reachable on demand.
- **No focus stealing — unless you ask for it.** New tabs are created in the
  background, and nothing fronts a tab as a side effect of ordinary driving:
  `goto`, `read`, `snapshot`, `fill`, `eval`, `screenshot` all leave your
  frontmost app alone. Three things deliberately do more, and only these:
  `focus`, `click --trusted` and `drop` make the RENDERER believe the tab is
  focused and visible (focus emulation; CDP input grants no user activation to
  a renderer that considers itself hidden) — **no window moves, and the tab the
  person's window shows stays the one it showed**. `focus --raise` calls
  `Target.activateTarget` and **genuinely takes the operator's screen**; it is
  the only one that does. Reach for plain `focus` unless a person needs to see
  the tab.
- ⛔ **Selecting a tab moves where the person's typing goes.** Whatever tab a
  Chrome window shows is where their keystrokes land the next time they bring
  Chrome forward. Before CLI 0.5.1 a plain `focus` (and `click --trusted`,
  `drop`) also selected the session's tab in its window; an agent's quiet
  `focus` left an Outlook calendar selected, and the person's typing created
  events named "A", "d", "w", "a", "cti" in their real calendar (issue #28,
  2026-10-14). So: `--show` and `focus --raise` are the only commands that
  select a tab on purpose — use them when a person is meant to look, and on an
  older CLI avoid `focus` on a tab where stray keys do damage (calendars, chat,
  editors).
- **Show the work: `--show` / `BAC_SHOW_TAB=1`.** A person watching the Chrome
  window sees whichever tab is SELECTED, and the tabs you work in are background
  tabs — so by default they watch one stale page while titles change elsewhere
  (filmed: eleven minutes on one tab during a real round). `goto --show` and
  `new --show` make your tab the selected one; `export BAC_SHOW_TAB=1` turns it
  on for every `goto`/`new` in the shell, so a skill sets it once.
  **It only selects when the automation Chrome is already the frontmost app**,
  and otherwise does nothing and says `Tab not shown: another app … is in front`.
  That is the design, not a limitation to work around: on current Chrome every
  way of selecting a tab from outside (`Target.activateTarget`,
  `Page.bringToFront`, `/json/activate`, a foreground `new`, `window.open`)
  also brings Chrome in front of whatever the person is using — measured
  2026-09-29. When Chrome is already in front nothing gets raised, which is the
  case of someone watching it. The person's everyday Chrome counts as "another
  app": it is checked by process, not by name. ⛔ Do not reach for `focus --raise`
  to "make it show" — that is the screen-taking version; keep it for the moments
  a person must look (a sign-in, a CAPTCHA). **macOS and Windows**; on Linux
  `--show` reports that it cannot tell and does nothing. On Windows each
  `--show` costs about 0.9 s (a PowerShell probe of the foreground window), so
  turn it on where someone may be watching, not by reflex for batch work.
- **Self-healing.** If the tab was closed (or Chrome restarted and reissued
  targetIds), the next `goto` just opens a fresh background tab for that session.
- **Refs live in the DOM.** `snapshot` stamps `data-ba-ref="e7"` onto each
  interactive element and returns the list. A later `click e7` finds it by that
  attribute. Because each invocation is a fresh process, **re-snapshot after any
  action that changes the DOM** — refs from an old snapshot go stale, exactly
  like Playwright refs.
- **Clicks/fills are JS-dispatched** (a real click's pointer + mouse events, then
  `element.click()`; native value setter + `input`/`change`). This works on
  background tabs without taking focus, and drives Radix / headless-UI controls.
  Trade-off: not `isTrusted`, so a few anti-bot / payment flows reject them (see Gotchas).

## Setup (per machine)

```bash
npm install -g @generativereality/browser-automation
browser-automation launch     # start Chrome, and prove it can still make renderers
browser-automation doctor     # verify Node, Chrome, renderer capacity, targets, sessions
```

`launch` is idempotent — safe to call when Chrome is already up. **It also
verifies the browser works**, which is a different question from whether one is
running: it ends with either

```
✔ Renderer capacity: a new tab got a live renderer in 47ms — this Chrome works.
```

or a non-zero exit and the full renderer-wedge diagnosis. That matters because a
held port, a `/json/version` that answers and a `list` full of targets are all
properties of the browser **process**, and the way a long-lived Chrome dies is
that it keeps all three while losing the ability to give any new tab a
**renderer** (see Gotchas, and [`references/renderer-health.md`](references/renderer-health.md)). Older CLIs printed `nothing to do.` in exactly that
state — **if your `launch` ends without a `Renderer capacity:` line, you are on
one of those; run `doctor`, which is the same probe.** Override the profile path
with `BROWSER_AUTOMATION_PROFILE=...`. `BROWSER_AUTOMATION_CDP=http://localhost:PORT`
drives a browser somebody else started on a port instead — which exposes it to
everything on the computer, so only for a browser that holds no logins.

**Moving off the port.** If this user's browser from an older CLI is still on the
port, `launch` stops and says so: `browser-automation launch --restart` quits it
(closing its tabs; logins are kept, and the profile moves out of Chrome's folder
as below) and starts it on the pipe. A browser on the port with a *different*
profile is left alone and only named.

**The profile lives in `~/.browser-automation/chrome-profile`** (`browser-automation
profile` prints it). Older CLIs kept it inside Chrome's own folder,
`~/Library/Application Support/Google/Chrome/browser-automation`, and `launch` moves
it out the first time it can — logins included; the move is a single rename and
Chrome's cookie key lives in the Keychain, not in the path. To move it on demand:

```bash
browser-automation profile --migrate    # refuses, changing nothing, if a Chrome has it open
browser-automation launch --restart     # quits Chrome first, then moves it and relaunches
```

**Why it moved: macOS decides access to Chrome's folder per HOST app.** A session
started from a terminal that was once allowed reaches it; one started by an app
that was not — Clerk.AI, denied in 2026-08 and silently refused ever since — gets
`EPERM`, and Chrome dies with

```
Failed to create …/browser-automation/SingletonLock: Operation not permitted (1)
Failed to create a ProcessSingleton for your profile directory. … Aborting now
```

**That is not a stale lock**, and there is no lock file to delete. It is also why
the same command works from your terminal and fails from an app. ⛔ **Do not work
around it with a scratch `--user-data-dir` or `BROWSER_AUTOMATION_PROFILE` pointed
at an empty folder**: Chrome starts, and the person is signed out of every site in
the real profile. Run `browser-automation profile --migrate` once from a terminal
that can reach the old folder; every host reaches the new one.

## Commands

Page commands take a tab selector — `-s <session>` (default `$BAC_SESSION`, else
`default`), `-m <url/title substr>`, or `-t <targetId>`.

| Need | Command |
|---|---|
| Start the Chrome + verify it can make renderers | `browser-automation launch` |
| Diagnose setup (incl. renderer capacity) | `browser-automation doctor` |
| Where the Chrome profile lives / move it out of Chrome's folder | `browser-automation profile` / `profile --migrate` |
| List sessions + every open tab (id, title, url) | `browser-automation list` |
| Open a background tab | `browser-automation new -s work [url]` |
| A SECOND login next to the user's (another account) | `browser-automation new -s cf2 --context cloudflare-2 https://dash.cloudflare.com` |
| List / stop / remove / guard login contexts | `browser-automation context` / `context stop <name>` / `context forget <name>` / `context guard <name>` (work logins: allowlist required, masking always on) |
| Navigate (session tab created if needed) | `browser-automation goto -s work https://example.com` |
| Drive a tab the user already opened | `browser-automation snapshot -m nordnet` |
| Adopt an open tab into a session | `browser-automation bind -s bank -m nordnet` |
| List interactive elements (refs) | `browser-automation snapshot -m op.fi` |
| Click by ref | `browser-automation click -m op.fi e7` |
| Press a key on a ref (listbox, menu, cmdk list) | `browser-automation key -s app e7 Enter` |
| Type into a field by ref | `browser-automation fill -s work e3 "value" [--submit]` |
| Read page text (or a selector) | `browser-automation read -m op.fi ['.balance']` |
| Evaluate JS in the tab (escape hatch) | `browser-automation eval -m op.fi 'document.title'` |
| Download a file / CSV export | `browser-automation download -m bank --click e42` (or `--url <href>`) |
| Set files on a known `<input type=file>` | `browser-automation setfiles -m app e7 ~/Desktop/clip.mp4` |
| Upload via a button that opens a file chooser | `browser-automation upload -m app --click e9 ~/Desktop/clip.mp4` |
| Drop file(s) onto a drag-and-drop zone | `browser-automation drop -m app e7 ~/Desktop/clip.mp4` (add `--js` for a synthetic drop) |
| Inspect network (find the API, headers, bodies) | `browser-automation network -m bank --reload --filter api --headers --body` |
| Screenshot a tab | `browser-automation screenshot -m op.fi --full -o shot.png` |
| Screenshot at phone size | `browser-automation screenshot -s phone --viewport 384x740@3 --mobile -o phone.png` (signed out: open the tab with `--context signed-out --empty-profile`; see references/page-recipes.md) |
| Make a hidden tab render (charts, video, polling) | `browser-automation focus -s work` (add `--raise` to really front it) |
| Let a person watching Chrome see the tab you work in | `goto --show` / `new --show`, or `export BAC_SHOW_TAB=1` once |
| The tabs YOU opened (to close when done) | `browser-automation list --mine` |
| **Done: close the tabs you opened** | `browser-automation close --mine` (`--dry` to preview) |
| Judge every open tab: close abandoned ones, list the rest | `browser-automation gc --unused --dry` (then without `--dry`) |
| Prune stale session bookmarks + dead tabs | `browser-automation gc --dry` (then without `--dry`) |
| Restart Chrome (LAST resort — closes ALL tabs, for EVERY session; only once `doctor` confirms the Mach name is absent) | `browser-automation launch --restart` |
| Forget a session (tab stays open) | `browser-automation close -s work` |
| Forget **and** close the browser tab | `browser-automation close -s work --tab` |

Typical loop:

```bash
browser-automation goto -s work https://app.example.com/login
browser-automation snapshot -s work          # -> e1 input, e2 input, e3 button …
browser-automation fill -s work e1 "user@example.com"
browser-automation fill -s work e2 "secret" --submit
browser-automation snapshot -s work          # re-snapshot: DOM changed after submit
browser-automation read -s work '.account-balance'
```

## Close the tabs you opened — and only those

Every tab is a renderer process in the person's Chrome. Tabs left open pile up
(77 renderers on the maintainer's Mac in Dec 2026, most from sessions that had
finished), so **when you are done with the browser, close what you opened**:

```bash
browser-automation list --mine      # the tabs this agent opened
browser-automation close --mine     # close them and forget their sessions
```

The CLI records which agent opened each tab (`new`, or `goto -s` when it had to
open one), keyed by `$BAC_OWNER` or Claude Code's session id. So:

- **Never close a tab you found open.** A tab you reached with `-m`/`-t` or
  adopted with `bind` may be the person's own, or was open before your session
  and is only borrowed. `close --mine` leaves it alone by design; don't
  `close --tab` it either unless the person asks.
- Done means done with the task, not with one command: keep a tab you will come
  back to (a login you are waiting on, a page the person is watching).
- Not running in Claude Code? `export BAC_OWNER=<a stable id for your session>`
  (and `BAC_OWNER_PID=<your process id>` so others can tell when you've ended)
  before opening tabs.

### Cleaning up tabs others left — judge, then ask

Never mass-close by count. `gc --unused --dry` reads every open tab and sorts it:

- **close**: opened by this CLI, its agent has ended, nobody used it for `--idle`
  (default 2h), nothing is typed in it, and it is not showing in a window. Safe:
  `gc --unused` closes only these, and writes each to
  `~/.browser-automation/closed-tabs.jsonl` so it can be opened again.
- **keep**: its agent is still running, or someone used it recently.
- **ask**: no record of who opened it (opened by hand, or before the CLI kept these records), or
  found open by an agent, or opened by an agent that can't be identified; or it
  has something typed in it, was raised for the person (`focus --raise`), or did
  not answer when looked at. These
  may be the person's: **list them to the person (title + URL) and ask which to
  close**, then `close -t <id> --tab` each one they name. Don't close one on a
  guess, however old it looks.

**Leaving a tab for the person to finish** (a filled form, a page ready to
publish, a page to read)? Bring it up with `focus --raise`: it is then theirs, and
never closed. Without that, it closes by itself 2 hours after your session ends.

### Tidying in passing

`new` and `goto` tidy at most once an hour, and print a line when they did
something. `BAC_TIDY` picks what:

- `close` (default): closes the tabs `gc --unused` would, except pages from this
  computer's disk (`file:`), which are often put up for the person to read, and
  rests the other idle ones.
- `rest`: closes nothing. A tab this CLI opened that no command used for 30 minutes is
  frozen. It stops using the processor; its page and what is typed in it stay.
  Your next command to it wakes it, and so does the person selecting it. A page
  that must keep working while you are away for longer (an upload, a timer that
  keeps a login alive) needs a command now and then, or `BAC_TIDY=off`.
- `off`: neither.

`gc --orphans` (closes every tab no session claims) is the blunt tool; prefer
`gc --unused`.

## Parallel sessions — one per Claude Code tab

Give each session a distinct `-s` name and they never interfere. Either pass
`-s` every call, or set it once for the shell:

```bash
export BAC_SESSION="$(basename "$PWD")"   # every command in this shell uses it
browser-automation goto https://app.example.com
```

Each session drives its own background tab in the same Chrome. No shared
connection, no id collisions, no active-tab fighting — that's the whole point of
the per-target model.

## Auth-persistence — log in once, reuse forever

The persistent profile carries cookies and extensions, so for most sites you log
in once (interactively, in the headed window) and every later run just works:

```bash
browser-automation goto -s cf https://dash.cloudflare.com
# user completes login in the Chrome window; cookies land in the profile
browser-automation read -s cf                 # later runs: already authenticated
```

There's no `state-save`/`state-load` to manage — the profile *is* the auth store.

### A second account, or a project of its own — `--context <name>`

The profile holds ONE login per site. For a second account beside it (two
Cloudflare dashboards), or to keep a whole project's logins apart from the
user's (a client's Google Workspace, AWS), open the session in a named **login
context**: a separate Chrome with its own profile, pipe and window, started on
demand. The user's own Chrome is not touched.

```bash
browser-automation new -s cf2 --context cloudflare-2 https://dash.cloudflare.com
# FIRST time only: the user signs in to the account in the new (coloured) window
browser-automation read -s cf2                # follows the session's context — no flag
```

- **A project uses one context for all its sessions: set `BAC_CONTEXT`** in the
  env of the project's Claude settings — e.g. `"env": {"BAC_CONTEXT": "gapminder"}`
  in `.claude/settings.json`, or in a separate account's `$CLAUDE_CONFIG_DIR/settings.json`.
  Then every NEW session, `-m`/`-t`, `list` and `doctor` use that Chrome with no
  flag, and nothing of the project lands in the user's main profile. ⛔ If a
  project should be separate and `BAC_CONTEXT` is not set, ask before working in
  the main profile — a logout or sign-in there is the user's real account.

- **A session remembers its context**: later commands on `-s cf2` go to that
  Chrome without `--context`. A session can't change context; use another `-s`.
- **It is a real profile** (`~/.browser-automation/contexts/<name>/chrome-profile`):
  logins and extensions persist across restarts, like the main profile.
- **How a new context starts** — chosen once, when it is first made:

  | | extensions (password manager…) | site logins, cookies | Chrome's own Google sign-in |
  |---|---|---|---|
  | default | ✅ copied, still signed in | ❌ none | ❌ signed out |
  | `--full-copy` | ✅ | ✅ every one, personal too | ✅ — may become the DEFAULT Google account |
  | `--empty-profile` | ❌ | ❌ | ❌ |

  The source is the AUTOMATION profile, never the user's ordinary Chrome. With
  `--full-copy`, Google pages pick the copied personal account and `?authuser=`
  does not move them: open
  `https://accounts.google.com/AccountChooser?Email=<work address>&continue=<url>`.
- **Each context's window has its own colour**, and its profile is named after
  it, so the user can tell the Chromes apart (`context` names the colours).
  Contexts made before 0.6.1 get theirs at their next start.
- **Starting it does not take the screen**: Chrome starts without a window, and
  the first tab opens one behind whatever the user is using. `goto`/`new`
  start it when it isn't running; `context stop <name>` quits it; `context
  forget <name> [--delete-profile]` removes it.
- **`context` lists every Chrome** — the user's own and each context's — with
  port, pid, colour and sessions. `list` says which Chrome its tabs are in.
- `-m`/`-t`, `list`, `doctor`, `launch` act on the user's Chrome unless given
  `--context <name>` (or `BAC_CONTEXT`). A session always stays in the Chrome
  it was opened in; only an explicit `--context` that disagrees is refused.
- ⛔ **Not a second Chrome profile in the main Chrome, not an incognito-style
  CDP context.** A second profile becomes Chrome's default while its window is
  open — every other session's new tab opens in it, logged out. A CDP
  `createBrowserContext` hides its tabs from extensions (Bitwarden: `No tab with
  id`), so passkeys and autofill fail. Measured in issue #31.

## Gotchas

- ⛔ **`refused … allowlist` / `… listed as read-only` / Chrome's "… is blocked" page is the site allowlist (README, Site allowlist), set up on purpose** — stop and say which site and command; never retry via another command, raw CDP or context. `read`/`snapshot`/`screenshot` still work on read-only sites.
- **Values may contain `--` freely.** `fill -s work e3 "see the --native flag"`
  and a whole markdown brief with `---` rules go through as one quoted argv
  element. Only a value that *begins* with a dash and is option-shaped
  (`--force`, `-5`) needs the POSIX separator: `fill -s work -- e3 "--force"`.
  An error naming the element (`'--force' is not an option of 'fill'`)
  means exactly that — add `--`, do not re-quote.
- **Refs go stale after any DOM change**, not just navigation. Snapshot → use
  those refs for one action → re-snapshot. "ref not found" means re-snapshot.
- **`isTrusted` / synthetic events.** Clicks and fills are JS-dispatched by
  default and need no focus. **Radix and headless-UI triggers, menu items and popovers
  work with a plain `click`** (a Radix Select option is picked by keyboard; the CLI prints
  `(keyboard)`); for keyboard-driven lists use `key [ref] Enter` / `ArrowDown` / `Escape`.
  Only widgets that check `isTrusted` ignore this. **For those clicks, pass `--trusted`** — it dispatches a real CDP `Input.dispatchMouseEvent`, makes the
  renderer treat the tab as focused+visible (CDP input no-ops on a backgrounded
  tab; the person's window keeps showing its own tab) and waits for the element to be actionable (stable position +
  unoccluded hit-test) before pressing. For fills, pass `--native` to drive
  character insertion through CDP `Input.insertText`, which fires real
  `beforeinput`/`input` events.
  `--trusted` brings the tab's renderer to the foreground, so use it only when
  the default click "succeeds" but nothing happens. The CLI prints `✔ clicked e7`
  on a dispatched event regardless of whether the widget reacted, so a silent
  no-op is the signature, not an error. Canonical cases: LinkedIn artdeco dropdown
  items, and **framework-state form widgets whose inputs are `readonly` with
  no `name`** (Viking Line's booking selectors — the visible fields are display
  shells; the real state lives in the framework, so `fill` and DOM value-setting
  do nothing at all).
- **There is NO way to send real (trusted) keystrokes.** `key` dispatches an untrusted
  `keydown`/`keyup`, enough for listboxes, menus and cmdk lists, but it types nothing into a
  text field. `fill --native` never fires `keydown`, so a combobox that filters on keystrokes
  stays empty. ⛔ **Do not hand-roll a
  raw-CDP trusted click** — `--trusted` already waits for actionability; check
  `browser-automation click --help` before building anything. A form can also swallow a
  dispatched click and fall through to a native POST (a raw `{"message":"Not Found"}` page,
  nothing saved): use `--trusted`, and on any settings page verify by reloading and re-reading.
  → The raw-CDP `Input.dispatchKeyEvent` recipe and its two traps are in
  [`references/input-and-forms.md`](references/input-and-forms.md).
- **WebAuthn / security keys need a genuinely focused, visible tab, and you cannot supply the
  touch.** The prompt silently never opens on a backgrounded tab. Check
  `eval '({f:document.hasFocus(),v:document.visibilityState})'` and hand hardware-2FA steps to
  the user with the window frontmost. Detail: [`references/input-and-forms.md`](references/input-and-forms.md).
- **Controlled-form state stickiness.** The input shows the new value but the submit sends the
  old one (React Hook Form, Formik, Blocket's price field). Use **`fill --native --verify`**
  first; if even that does not stick, bypass to the form's API — the fetch-hook recipe is in
  [`references/input-and-forms.md`](references/input-and-forms.md).
- **Cross-origin iframes are separate CDP targets.** `read`/`snapshot` see the
  page's own document and same-origin frames, not cross-origin iframes (common
  for SSO bank login widgets and embedded captchas). If the content you need
  lives in a cross-origin iframe, it has its own `webSocketDebuggerUrl` — the
  per-page CDP escape hatch below can read it directly.
- **Downloads.** `download` arms the CDP browser download API and waits for
  completion, then reports the saved path (default `~/.browser-automation/downloads/`).
  Trigger it with `--click <ref>` on the export link/button, or `--url <href>`
  for a direct CSV endpoint (e.g. OP's `a[href*=csv.do]`). **Caveat:** a button
  whose JS handler builds a client-side **blob** and clicks it via a *nested*
  synthetic click won't fire (Chrome activation quirk) — for those, grab the
  underlying export URL/endpoint and use `--url`, or the site's API.
- **File upload — three paths:** `setfiles [ref] [path…]` for a static `<input type=file>`;
  `upload --click [ref] [path…]` for a button that opens a native file chooser; `drop [ref]
  [path…]` for a drag-and-drop zone with no file input (`--js` for a synthetic drop that needs
  no focus emulation). ⛔ **Upload once, verify by `snapshot`/`screenshot`, and don't blindly
  retry** — each successful run adds another attachment, and apps reset `files` to 0 after
  consuming it. How each path works and when to pick it:
  [`references/input-and-forms.md`](references/input-and-forms.md).
- **A NEW tab's renderer can be slow rather than broken — do not restart Chrome for it.**
  ⛔ `launch --restart` closes **every tab of every session** sharing this Chrome (it has
  destroyed other sessions' unrecoverable work). Retry, or drive a tab that already works.
  Restart **only** once `doctor` reports the Mach rendezvous service **absent**, and **ask the
  person first — never restart unilaterally**.
- **"The site is blocking us" may really be Chrome unable to make renderers** — `Page.enable
  timed out` even for `example.com`, cross-origin `net::ERR_ABORTED`, a `goto` that quietly
  became slow, while `launch`, `/json/version` and `list` all look healthy. Run `doctor`
  before blaming the site.
- **A backgrounded tab may never paint, and `read`/`snapshot` will not tell you** — it looks
  like the page lacks the element. Diagnose before changing selectors:
  `eval '({ready:document.readyState,vis:document.visibilityState,len:document.body.innerText.length})'`.
  `hidden` with a stuck `len` ⇒ run `focus` on the tab (`hidden` alone is normal). If `eval`
  itself times out, it is the renderer wedge instead: run `doctor`.
- → **Read [`references/renderer-health.md`](references/renderer-health.md)** whenever
  `new`/`goto`/`eval` time out or turn slow, a site seems to block you, a page reads as a
  frozen shell, or a restart is on the table. It has the measurements, the two corroborating
  checks, the wedge mechanism, the recovery order, and the never-paints-vs-wedge table.
- **Page still loading.** `goto` waits for the load event, but SPAs render after.
  If a `read`/`snapshot` looks empty, re-run after a moment, or snapshot again
  once a known element should be present.
- **`launch` works on macOS, Linux and Windows.** On Windows it needs only Node
  (no Git Bash): it finds `chrome.exe` in Program Files or `%LOCALAPPDATA%`
  (override with `BROWSER_AUTOMATION_CHROME`), uses the same profile
  (`%USERPROFILE%\.browser-automation\chrome-profile`) and the same rules —
  idempotent, refuses a port held by a Chrome this account did not start, and
  `--restart` quits Chrome cleanly so the logins survive. ⛔ So do not start
  Chrome by hand on Windows any more; that was the workaround for CLIs older than
  0.4.18, which refused with `unsupported OS MINGW64_NT`. A cold start
  opens no window (macOS and Windows): the first tab does, behind the app in front.
  When the user has to see it (a sign-in), bring it up with `focus --raise`.
  → **Read [`references/windows.md`](references/windows.md)** before driving from
  Git Bash or PowerShell: the CLI is often not on `PATH` there, `list` cannot tell
  you whether a browser is up, and `|` in an `eval` breaks through the `.cmd` shim.
- ⛔ **Every `eval` on a session shares ONE JavaScript context**, so a `const` from
  an earlier call is still declared, and reusing the name fails with
  `SyntaxError: Identifier 'b' has already been declared`, which reads as a
  quoting problem in the expression you just wrote. ⇒ Wrap every `eval` body in
  an IIFE: `(() => { const t = …; return …; })()`.
- ⛔ **`read` is not a byte-exact transport.** It returns *rendered* text, so
  soft-wrap points leak into long unbroken strings: the same JSON endpoint read
  twice gave `696febae99cb770065879511` and `696 febae99cb770065879511`. Nothing
  errors and it still parses. ⇒ When the bytes matter (JSON you will commit or
  diff, anything hashed), use `download --url [endpoint]`, which was byte-identical
  across repeated reads.
- ⛔ **A background tab's cross-origin iframes screenshot as blank space** (payment
  forms, embedded PDF viewers, widgets) while everything around them renders, so
  it reads as a broken page. The renderer is simply not painting them: run `focus`
  on the tab first, and capture the **viewport**, not `--full` (with
  `captureBeyondViewport` they composite at their pre-capture width, narrow and
  clipped). A blank region on a page with no cross-origin iframes is a real finding.
- **Controls that ignore `click`** (`click` vs `--trusted`), hidden
  dialogs, stalled infinite scroll, React composers, GitHub image attachments,
  uploads that do nothing in a background tab, social profile editors and post schedulers:
  **[`references/page-recipes.md`](references/page-recipes.md)**.
- **This needs the operator's machine, awake.** The shared headed Chrome and its
  logins live there, so a cloud run (a scheduled remote agent) cannot use it, and a
  closed lid sleeps the machine (`caffeinate` prevents idle sleep, not lid-close
  sleep). Split the work: browser- and login-bound steps locally; research and
  repo work wherever.
- **`screencapture` / `osascript` are not a fallback without macOS grants.**
  Ungranted, they fail with `could not create image from display` and AppleEvent
  `-1712`: Screen Recording and Automation permissions, not missing capability.
  Probe with one line before relying on them.

## Network insights — find the API behind a page

`network` captures requests during a window (and an optional trigger), so you
can discover the JSON API a dashboard calls, capture the auth headers it uses,
and read response bodies — then scrape via that API instead of the DOM (more
robust). Triggers: `--reload`, `--click <ref>`, `--nav <url>`, or passive.

```bash
browser-automation network -m bank --reload --filter api --headers --body
browser-automation network -m app --click e12 --filter graphql --body
```

`--headers` surfaces `authorization` / `cookie` / `x-*` / `content-type` (e.g.
Revolut's `x-registered-identity` / `x-device-id` for statement replay).
**Caveat:** `--reload` on a *bank* tab can re-trigger its login challenge — for
banks prefer a `--click` on an in-app element that fetches data, not a reload.

## Escape hatch — raw per-page CDP for pure scraping

When you just need to read a value out of a specific tab (no clicks), a raw
WebSocket to that tab's `webSocketDebuggerUrl` + `Runtime.evaluate` is the most
robust thing possible — it's exactly what this CLI does internally, and it works
even on tabs the CLI doesn't own. `browser-automation read` covers the common
case; drop to raw CDP only for cross-origin-iframe reads or one-off probes.

## Hit a shortcoming or bug? Fix it — it's open source

This CLI is `@generativereality/browser-automation`
(`github.com/generativereality/browser-automation`). When a site needs something the CLI
can't do, or it misbehaves, **fix it at the source rather than working around it forever**.
⛔ **Never `npm link`** a clone (it hijacks the machine-global bin for every parallel
session), and never publish yourself — propose a PR for the user. How to clone, where the
code lives, how to validate with `node dist/index.js`, and the PR steps:
[`references/contributing.md`](references/contributing.md).

## Troubleshooting

- **Which Chrome `launch` starts:** `CHROME` / `BROWSER_AUTOMATION_CHROME` when it
  points at an executable; otherwise macOS `/Applications` then **`~/Applications`**
  (where an account that cannot write `/Applications` gets Chrome installed),
  Windows Program Files then the per-user `%LOCALAPPDATA%` install, Linux
  `google-chrome`/`chromium` on PATH. `doctor` prints the one it found — check that
  line before concluding "Chrome is not installed". Before 0.4.19 the macOS launcher
  only knew `/Applications` and ignored `CHROME`.
- **`No CDP browser on http://localhost:<port>`**, **`No browser on …cdp.sock`** or
  **`The broker is hung`** → `browser-automation launch`, which replaces a hung broker. An older
  CLI refuses: stop the two pids in `~/.browser-automation/broker.json`, then launch.
  If it says the port is held by ANOTHER user, that is not your Chrome and
  driving it would act in their session — quit Chrome in that account, or set
  `BROWSER_AUTOMATION_PORT`.
- **`SingletonLock: Operation not permitted` / "Failed to create a ProcessSingleton"**
  → macOS refused the app this session runs under access to **Chrome's** folder,
  where old CLIs kept the profile (see Setup). Not a stale lock; do not delete
  anything. Upgrade the CLI (`npm install -g @generativereality/browser-automation@latest`)
  and `launch` again: current versions start Chrome through `open(1)`, under
  Chrome's own identity, so it opens its folder whatever app you run under, and
  they move the profile to `~/.browser-automation/` when they can.

  **What to tell the person — and what NOT to.** ⛔ **Do not ask them to grant
  Full Disk Access** (to the app, to the terminal, to anything). It does work, and
  it hands that app every file on the Mac to fix a problem that needs none of it:
  an agent in Mind My Money said exactly that on 2026-09 — *"let Mind My Money
  reach that folder. Full Disk Access does it, but it also opens far more than
  Chrome"* — when the real fix was a CLI upgrade. Also do not suggest a fresh
  profile or `BROWSER_AUTOMATION_PROFILE` pointed at an empty folder: that signs
  them out of every bank and portal. If `launch` still reports `Profile not moved`
  after upgrading, the browser works anyway (the old folder is still used); the
  one-time move needs a host macOS allows into Chrome's folder, so the ask is small
  and exact: *open Terminal and run `browser-automation profile --migrate`; if macOS
  asks whether Terminal may access data from other apps, allow it.*
- **`command not found: browser-automation`** → `npm install -g @generativereality/browser-automation`.
- **The Chrome on the port is on a profile you did not expect** → someone worked
  around a launch failure by hand (`BROWSER_AUTOMATION_PROFILE`, a typed
  `--user-data-dir`), and that instance has few or no logins. Read the live
  browser's profile before trusting a drive: the `profile` field of
  `~/.browser-automation/broker.json` (a context's is in `contexts/<name>/`). The
  shared profile is `~/.browser-automation/chrome-profile`. ⚠️ Do not just kill it;
  it may be the operator's live browser. Ask, then `launch`.
- **Chrome was quit, crashed or restarted** → nothing to do; the next `goto` starts
  Chrome if it is not running and recreates the session's tab (sessions self-heal;
  `list` shows `stale`). A Chrome that runs but does not answer is never replaced
  this way: run `doctor`.
- **A login wall on a repeat run** → the profile lost cookies (rare) or the site
  logged you out; just log in again in the headed window.
- **CAPTCHA / bot challenge** → expected on heavily-protected sites; pause for the
  user, or fall back to a vendor API/CLI if one exists.
