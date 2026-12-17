# Benchmark: browser-automation, Playwright CLI and agent-browser

`bench.py` opens the same local page (`page.html`, served on 127.0.0.1, so the
network is out) with each tool and prints its text. Every tool runs in its own
throwaway home and browser profile under `/tmp`; your own Chrome profile is
never touched. Standard library Python only.

```bash
python3 bench/bench.py --runs 10 --headed \
  --ba path/to/browser-automation \
  --ab path/to/agent-browser \
  --pw path/to/node_modules/.bin/playwright-cli \
  --json results.json
```

Or on GitHub's macOS runner: Actions → Bench → Run workflow (it also runs on a
pull request that touches `bench/`). The table lands in the job summary.

## What is measured (median of `--runs`)

| Column | What it is |
|---|---|
| On disk | What the tool installs, the browser excluded. Playwright CLI: its `node_modules`, plus the Node runtime it needs |
| Cold | Nothing running (no browser, no daemon) → the page's text printed. browser-automation: `launch` + `goto` + `read`; agent-browser: `open` + `get text body`; Playwright CLI: `open` + `eval document.body.innerText` |
| Warm | Browser (and daemon) already up → navigate + print the text |
| One read | Page already open → one command that prints its text |
| Resident | Memory (RSS) of the tool's own processes that stay running between commands, the browser excluded: browser-automation's broker, agent-browser's daemon, Playwright CLI's Node daemon |

Each tool runs with its own defaults: browser-automation always drives a
headed Chrome; agent-browser and Playwright CLI default to headless. `--headed`
adds a headed row for each of them, so the same kind of browser can be compared.
All three drive the installed Google Chrome here (none downloaded a browser).

browser-automation's cold start includes `launch`'s renderer check (it opens
one tab to prove the browser can still make renderers).

## Results

See the pull request that added this folder, and the Bench workflow's runs.
