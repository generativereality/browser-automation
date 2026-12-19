#!/usr/bin/env node
// The agent's side of an MCP server, for bench.py: an MCP client (the official
// @modelcontextprotocol/sdk) that drives one server over stdio, as an agent does.
//
//   node bench/mcp_client.mjs <folder whose node_modules holds @modelcontextprotocol/sdk>
//
// bench.py keeps this process running (it stands for the agent, which is already up) and
// sends it one JSON command per line on stdin; it answers one JSON line per command:
//   {"op":"start","entry":"<server .js>","args":[...],"env":{...},"cwd":"..."}  spawn + initialize
//   {"op":"goto","url":"..."}   the server's navigate tool
//   {"op":"read"}               the server's snapshot tool (what an agent reads a page with)
//   {"op":"eval"}               the server's evaluate tool: document.body.innerText
//   {"op":"stop"}               close the client, which ends the server
// -> {"ok":true,"text":"...","pid":123} or {"ok":false,"error":"..."}
// The server's path comes on stdin, not argv, so bench.py can find the server's processes
// by its folder without counting this one.
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { createInterface } from "node:readline";

const req = createRequire(process.argv[2].replace(/\/?$/, "/") + "package.json");
const load = (p) => import(pathToFileURL(req.resolve(p)).href);
const { Client } = await load("@modelcontextprotocol/sdk/client/index.js");
const { StdioClientTransport } = await load("@modelcontextprotocol/sdk/client/stdio.js");

// Each server's tools for the same three things. Chrome DevTools MCP (since its page-id
// routing became the default) needs the page's id on every page tool, so an agent's first
// step is list_pages: the first goto after a start does that too, and it is timed with it.
let pageId = null;
const TOOLS = {
  chrome_devtools: {
    first: async () => {
      const t = await call(["list_pages", {}]);
      const m = t.match(/^(\d+): .*\[selected\]/m) || t.match(/^(\d+): /m);
      if (!m) throw new Error(`list_pages: no page id in ${t.slice(0, 300)}`);
      pageId = Number(m[1]);
    },
    goto: (url) => ["navigate_page", { pageId, type: "url", url }],
    read: () => ["take_snapshot", { pageId }],
    eval: () => ["evaluate_script", { pageId, function: "() => document.body.innerText" }],
  },
  Playwright: {
    goto: (url) => ["browser_navigate", { url }],
    read: () => ["browser_snapshot", {}],
    eval: () => ["browser_evaluate", { function: "() => document.body.innerText" }],
  },
};

let client = null, transport = null, tools = null;

async function call([name, args]) {
  const r = await client.callTool({ name, arguments: args }, undefined, { timeout: 90_000 });
  const text = (r.content || []).filter((c) => c.type === "text").map((c) => c.text).join("\n");
  if (r.isError) throw new Error(`${name}: ${text.slice(0, 300)}`);
  return text;
}

async function handle(m) {
  switch (m.op) {
    case "start": {
      transport = new StdioClientTransport({
        command: process.execPath, args: [m.entry, ...(m.args || [])], env: m.env, cwd: m.cwd, stderr: "ignore",
      });
      client = new Client({ name: "bench", version: "1.0.0" });
      await client.connect(transport); // spawn + initialize + initialized
      const name = client.getServerVersion()?.name;
      tools = TOOLS[name];
      if (!tools) throw new Error(`unknown server ${name}`);
      return { pid: transport.pid, server: client.getServerVersion() };
    }
    case "goto": {
      if (tools.first && pageId === null) await tools.first();
      return { text: await call(tools.goto(m.url)) };
    }
    case "read": return { text: await call(tools.read()) };
    case "eval": return { text: await call(tools.eval()) };
    case "stop": {
      if (client) await client.close().catch(() => {});
      client = transport = tools = pageId = null;
      return {};
    }
    default: throw new Error(`unknown op ${m.op}`);
  }
}

const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const rl = createInterface({ input: process.stdin });
for await (const line of rl) {
  if (!line.trim()) continue;
  try {
    out({ ok: true, ...(await handle(JSON.parse(line))) });
  } catch (e) {
    out({ ok: false, error: String(e?.stack || e).slice(0, 800) });
  }
}
if (client) await client.close().catch(() => {});
