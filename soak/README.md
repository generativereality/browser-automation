# soak: do browser tools hang, drop or need a restart?

`soak/soak.mjs` runs one tool on one clean machine with three sessions at once and counts what fails.
One job per tool, so the tools never share a machine. `.github/workflows/soak-growth.yml` starts them.

Two kinds of run:

- **quiet**: normal work for hours, nothing broken on purpose. 25 minutes busy, 16 minutes idle, over and
  over, with one idle hour in the middle.
- **breaks**: the same work, and then each tool is broken in the same ways, three times each: its browser
  killed, its browser quit, its server or daemon killed, a tab's process killed, a page that never lets go
  of the processor, a page that never finishes loading, and a page with an open dialog. With `--loads 2`
  also a machine with 30 busy processes per core for four minutes, twice.

## The rules (written before the first counted run, the same for every tool)

- **Command**: one MCP tool call, or one run of a command-line tool.
- **Hang**: a command with no answer after **90 seconds**. Every page in the quiet run loads within 5
  seconds. 90 and not 60, because Playwright itself gives up on a page after 60 seconds and says so; that
  is an error, not a hang.
- **Error**: a command that answers with a failure, or that answers as if all was well while the page does
  not show it (the wrong page, a click that did nothing).
- **Exit**: the MCP server, daemon or broker, or the browser, is gone or has another process id, and the
  test did not do it. Looked at every 20 seconds.
- **Lost page**: a read, with no navigation before it, that shows another page than the one the session
  opened last. **Lost login**: the test site says signed out.

After a failure the script does what an agent would do, in this order, and writes down which step helped:

1. `retry`: the same command again after 3 seconds.
2. `reopen`: opens its page again (up to twice, 5 seconds apart).
3. `restart`: what starts the tool again. For an MCP server, a new connection: in an interactive Claude
   Code session a person does that in `/mcp`, while `claude -p` does it by itself on the next call
   (https://code.claude.com/docs/en/mcp). For a command-line tool, its own start command, which an agent
   can run without anybody.
4. `kill`: every process of the tool and its browser killed by hand, then started again.

## Setups

Each tool as its own documentation starts it, in the plainest form that lets three sessions run at once:

| Tool | Setup | Browser |
|---|---|---|
| Playwright MCP | no options, each session in its own folder | with a window |
| Playwright CLI | `-s=<name>` | no window |
| agent-browser | `--session <name>` | no window |
| Chrome DevTools MCP | `--isolated` (without it the second session is refused) | with a window |
| browser-automation | `-s <name>`, one Chrome for all sessions | with a window |

The MCP servers are driven over stdio by the official MCP client, not by Claude Code: a result here is
about the server, not about how Claude Code handles its connection.

## Run it

Only on a clean machine: it kills every Chrome it finds. Actions → Soak → Run workflow, or

    CI=true SOAK_TOOLS=<folder> node soak/soak.mjs --tool playwright-mcp --mode quiet --minutes 310

`<folder>` is laid out as the workflow's install step does it. Tools: `playwright-mcp`, `playwright-cli`,
`agent-browser`, `chrome-devtools-mcp`, `browser-automation`. `soak/report.mjs` makes the tables.
