# Benchmark: browser-automation, Playwright CLI, agent-browser and two MCP servers

`bench.py` opens the same local page (`page.html`, served on 127.0.0.1, so the
network is out) with each tool and prints its text. Every tool runs in its own
throwaway home and browser profile under `/tmp`; your own Chrome profile is
never touched. Standard library Python only.

```bash
python3 bench/bench.py --runs 10 --headed \
  --ba path/to/browser-automation \
  --ab path/to/agent-browser \
  --pw path/to/node_modules/.bin/playwright-cli \
  --cdm path/to/node_modules/.bin/chrome-devtools-mcp \
  --pwm path/to/node_modules/.bin/playwright-mcp \
  --mcp-client path/to/folder-with-@modelcontextprotocol/sdk \
  --json results.json
```

The MCP servers (Chrome DevTools MCP, `chrome-devtools-mcp`, and Playwright MCP,
`@playwright/mcp`) are driven as an agent drives them: over stdio, by an MCP
client (`mcp_client.mjs`, the official `@modelcontextprotocol/sdk`). The client
stands for the agent, so it is started once outside every timing and its memory
is not counted. A read is the server's snapshot tool (`take_snapshot`,
`browser_snapshot`), which is how an agent reads a page through them; a second
table gives a read by their evaluate tool (`document.body.innerText`, the plain
text the CLIs print). Chrome DevTools MCP needs a page id on every page tool, so
the first navigation after a start calls `list_pages` first, timed with it.

Or on GitHub's macOS runner: Actions → Bench → Run workflow (it also runs on a
pull request that touches `bench/`). The table lands in the job summary.

## What is measured (median of `--runs`)

| Column | What it is |
|---|---|
| On disk | What the tool installs, the browser excluded. Playwright CLI: its `node_modules`, plus the Node runtime it needs |
| Cold | Nothing running (no browser, no daemon) → the page's text printed. browser-automation: `launch` + `goto` + `read`; agent-browser: `open` + `get text body`; Playwright CLI: `open` + `eval document.body.innerText` |
| Warm | Browser (and daemon) already up → navigate + print the text |
| One read | Page already open → one command that prints its text |
| Resident | Memory (RSS) of the tool's own processes that stay running between commands, the browser excluded: browser-automation's broker, agent-browser's daemon, Playwright CLI's Node daemon, an MCP server's Node process and its non-browser children |

For the MCP servers: cold = spawn the server + `initialize` + navigate + snapshot;
warm = navigate + snapshot with the server and browser up; one read = snapshot.

Each tool runs with its own defaults: browser-automation always drives a
headed Chrome; agent-browser and Playwright CLI default to headless; both MCP
servers default to headed. `--headed` adds a row in the other mode for each of
them (agent-browser and Playwright CLI headed, the MCP servers `--headless`), so
the same kind of browser can be compared.
All three drive the installed Google Chrome here (none downloaded a browser).

browser-automation's cold start includes `launch`'s renderer check (it opens
one tab to prove the browser can still make renderers).

## Results, 17 December 2026

Versions: browser-automation 0.9.0 (the Rust file), agent-browser 0.45.1,
Playwright CLI 0.1.26 (@playwright/cli). Median of 10. Each tool on its own
defaults, plus agent-browser and Playwright CLI headed.

**GitHub's macOS runner** (Apple M1, virtual, 3 cores, 7 GB, macOS 26.7.3,
Google Chrome 158.0.8127.108, Node 22.24; [run 50168383848](https://github.com/generativereality/browser-automation/actions/runs/50168383848)):

| Tool | Browser | On disk (browser excluded) | Cold: start → text | Warm: open + read | One read | Resident between commands | Failed |
|---|---|---|---|---|---|---|---|
| browser-automation | headed | 0.86 MB | 6377 ms | 92 ms | 21 ms | 2.7 MB | 0 of 30 |
| agent-browser | headless | 22.4 MB | 1477 ms | 44 ms | 10 ms | 14.0 MB | 0 of 30 |
| agent-browser --headed | headed | 22.4 MB | 2000 ms | 64 ms | 15 ms | 13.8 MB | 0 of 30 |
| playwright-cli | headless | 19.4 MB + Node 113 MB | 2526 ms | 1239 ms | 864 ms | 112.3 MB | 0 of 30 |
| playwright-cli --headed | headed | 19.4 MB + Node 113 MB | 3460 ms | 1306 ms | 916 ms | 111.5 MB | 0 of 30 |

**A MacBook Pro** (M1 Max, 10 cores, 64 GB, macOS 27.2.1, Google Chrome
159.0.8154.107, Node 26.12 from Homebrew). This Mac was very busy while it ran
(load average 870–920), so every number is slower than it would be on a quiet
machine; read it for the order, not the values:

| Tool | Browser | On disk | Cold | Warm | One read | Resident | Failed |
|---|---|---|---|---|---|---|---|
| browser-automation | headed | 0.86 MB | 5231 ms | 939 ms | 229 ms | 2.7 MB | 1 of 30 |
| agent-browser | headless | 22.4 MB | 16829 ms | 1665 ms | 470 ms | 13.0 MB | 0 of 30 |
| agent-browser --headed | headed | 22.4 MB | 6658 ms | 639 ms | 417 ms | 14.4 MB | 0 of 30 |
| playwright-cli | headless | 19.4 MB + Node 61 MB | 22336 ms | 6978 ms | 4242 ms | 108.2 MB | 0 of 30 |
| playwright-cli --headed | headed | 19.4 MB + Node 61 MB | 13447 ms | 9636 ms | 4743 ms | 64.8 MB | 0 of 30 |

What they show:

- **Size**: browser-automation is one 0.86 MB file; agent-browser is one
  22.4 MB file (26 times larger); Playwright CLI is 19.4 MB of packages plus
  Node (61–113 MB).
- **Memory between commands**: browser-automation's broker holds about 3 MB,
  agent-browser's daemon about 14 MB, Playwright CLI's Node daemon 65–112 MB.
- **Each command**: browser-automation and agent-browser are in the same range
  (tens of milliseconds on the runner); which is ahead changed from run to run.
  Both are 10 to 80 times faster per command than Playwright CLI, which starts
  Node for every command (about 0.8–1.3 s on the runner).
- **Cold start**: browser-automation is the slowest to start from nothing on
  the runner (median 6.4 s, from 2.7 s to 31 s): `launch` starts a full headed
  Chrome on a new profile and checks that it can make a renderer before it
  returns. agent-browser starts a headless Chrome in about 1.5 s. Day to day the
  automation Chrome is already running, so the warm columns are the usual case.
- **Failed**: on the busy Mac one browser-automation `read` timed out after
  30 s (and another took 10.8 s). Its tab is a background tab in a headed
  Chrome, which Chrome deprioritises when the machine is short of CPU;
  agent-browser and Playwright CLI start Chrome with background throttling
  turned off. Not seen on the runner.

Earlier runs on the same runner (before the bench stopped browsers cleanly
between cold runs) gave browser-automation 36–47 ms warm and 8–18 ms per read,
against agent-browser's 35–73 ms and 12–14 ms: the runner is shared and noisy,
so rerun it before quoting a per-command winner.
