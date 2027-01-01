#!/usr/bin/env node
// What does Claude Code do when Playwright MCP's server drops? The real Claude Code in a terminal (tmux), with a
// stand-in for the model on this machine (ANTHROPIC_BASE_URL) that only ever asks for one tool call: no account,
// no paid use. Linux, clean machine:  CI=true node side-by-side/claude-code-reconnect.mjs
import { createServer } from "node:http";
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, writeFileSync, appendFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it writes ~/.claude.json."); process.exit(1); }
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const VERSION = process.env.PWMCP || "0.0.88", KEY = "sk-ant-not-a-real-key-000000000000000000000000000000000000";
const sh = (c) => { try { return execFileSync("bash", ["-c", c], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }); } catch (e) { return `exit ${e.status}: ${e.stdout}${e.stderr}`; } };
const LOG = "soak-claude-code.jsonl";
const log = (o) => { const l = JSON.stringify(o); appendFileSync(LOG, l + "\n"); console.log(l); };
writeFileSync(LOG, "");

// --- the site, and the stand-in for the model ---
const results = new Map();
let asked = 0;
const srv = createServer((q, s) => {
  if (q.method === "GET" && q.url.startsWith("/page")) { s.setHeader("content-type", "text/html"); return s.end(`<title>${q.url}</title><p>hello`); }
  let b = "";
  q.on("data", (d) => (b += d));
  q.on("end", () => {
    let m; try { m = JSON.parse(b); } catch { s.statusCode = 404; return s.end("{}"); }
    if (q.url.includes("count_tokens")) { s.setHeader("content-type", "application/json"); return s.end('{"input_tokens":100}'); }
    // the newest request, wherever Claude Code put it among its own additions, and its result if there is one
    const blocks = (m.messages || []).flatMap((x) => (Array.isArray(x.content) ? x.content : [{ type: "text", text: String(x.content) }]));
    const n = [...JSON.stringify(blocks.filter((x) => x.type === "text")).matchAll(/PLEASE-CALL-(\d+)/g)].at(-1)?.[1];
    const tr = n && blocks.find((x) => x.type === "tool_result" && x.tool_use_id === "toolu_" + n);
    let out;
    if (tr) {
      const t = (Array.isArray(tr.content) ? tr.content.map((x) => x.text || "").join(" ") : String(tr.content)).replace(/\s+/g, " ");
      results.set(tr.tool_use_id, { error: !!tr.is_error || /### Error/.test(t), text: t.slice(0, 110) });
      out = { type: "text", text: "done" };
    } else if (n && m.tools?.length) {
      asked = Math.max(asked, +n);
      const has = m.tools.some((t) => t.name === "mcp__playwright__browser_navigate");
      out = { type: "tool_use", id: "toolu_" + n, name: "mcp__playwright__browser_navigate", input: { url: `http://127.0.0.1:${srv.address().port}/page?n=${n}` }, has };
      log({ call: +n, toolOffered: has, tools: m.tools.length });
      delete out.has;
    } else out = { type: "text", text: "ok" };
    const ev = (t, d) => s.write(`event: ${t}\ndata: ${JSON.stringify({ type: t, ...d })}\n\n`);
    const message = { id: "msg_" + Date.now(), type: "message", role: "assistant", model: m.model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 10, output_tokens: 1 } };
    const stop = out.type === "tool_use" ? "tool_use" : "end_turn";
    if (!m.stream) { s.setHeader("content-type", "application/json"); return s.end(JSON.stringify({ ...message, content: [out], stop_reason: stop })); }
    s.setHeader("content-type", "text/event-stream");
    ev("message_start", { message });
    ev("content_block_start", { index: 0, content_block: out.type === "tool_use" ? { ...out, input: {} } : { type: "text", text: "" } });
    ev("content_block_delta", { index: 0, delta: out.type === "tool_use" ? { type: "input_json_delta", partial_json: JSON.stringify(out.input) } : { type: "text_delta", text: out.text } });
    ev("content_block_stop", { index: 0 });
    ev("message_delta", { delta: { stop_reason: stop, stop_sequence: null }, usage: { output_tokens: 5 } });
    ev("message_stop", {});
    s.end();
  });
});
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
Object.assign(process.env, { ANTHROPIC_BASE_URL: `http://127.0.0.1:${srv.address().port}`, ANTHROPIC_API_KEY: KEY, DISABLE_AUTOUPDATER: "1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1" });

// --- Claude Code in a terminal ---
let call = 0;
const pane = () => sh("tmux capture-pane -p -t cc | grep -v '^ *$' | tail -25");
const type = async (t) => { sh(`tmux send-keys -t cc -l ${JSON.stringify(t)}`); await sleep(700); sh("tmux send-keys -t cc Enter"); };
async function startCc(addArgs) {
  sh("tmux kill-server"); sh("pkill -9 -f playwright-mcp"); sh("pkill -9 -f 'chrome.*user-data-dir'"); await sleep(1500);
  if (addArgs.http) await httpUp();
  const cwd = mkdtempSync(join(tmpdir(), "cc-")), home = process.env.HOME;
  writeFileSync(join(home, ".claude.json"), JSON.stringify({
    hasCompletedOnboarding: true, theme: "dark", customApiKeyResponses: { approved: [KEY.slice(-20)], rejected: [] }, 
    projects: { [cwd]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true } },
  }));
  mkdirSync(join(home, ".claude"), { recursive: true });
  writeFileSync(join(home, ".claude/settings.json"), JSON.stringify({ permissions: { allow: ["mcp__playwright"] } }));
  const add = addArgs.http ? "claude mcp add --transport http --scope user playwright http://localhost:8931/mcp" : `claude mcp add --scope user playwright npx @playwright/mcp@${VERSION}`;
  log({ ran: add, said: sh(`cd ${cwd} && ${add}`).trim() });
  sh(`cd ${cwd} && tmux new-session -d -s cc -x 180 -y 50 'claude --permission-mode default; true'`);
  await sleep(12000);
  return cwd;
}
async function turn(label) {
  const n = ++call, id = "toolu_" + n, t = Date.now();
  await type("PLEASE-CALL-" + n);
  while (!results.has(id) && Date.now() - t < 75000) await sleep(300);
  const r = results.get(id);
  const row = { step: label, works: !!r && !r.error, seconds: +((Date.now() - t) / 1000).toFixed(1), said: r ? r.text : "no tool result", ...(r ? {} : { pane: pane() }) };
  log(row);
  await sleep(2000);
  return row;
}
let http;
async function httpUp(extraEnv = {}) {
  http = spawn("npx", ["-y", `@playwright/mcp@${VERSION}`, "--port", "8931"], { stdio: "ignore", env: { ...process.env, ...extraEnv } });
  for (let i = 0; i < 60; i++) { try { await fetch("http://localhost:8931/mcp"); return; } catch { await sleep(500); } }
  throw new Error("http server not up");
}
const killServer = () => sh("pkill -9 -f playwright-mcp; echo killed");
const rows = {};
const scenario = async (name, f) => { log({ scenario: name }); const r = (rows[name] = []); try { await f(async (l) => r.push(await turn(l))); } catch (e) { r.push({ step: "failed to run", said: String(e) }); log({ failed: String(e), pane: pane() }); } };

await scenario("stdio, server killed", async (t) => {
  await startCc({}); await t("before");
  killServer(); await sleep(5000); await t("next call after the drop"); log({ pane: pane() });
  await type("/mcp reconnect playwright"); await sleep(12000); log({ pane: pane() }); await t("after /mcp reconnect playwright");
});
await scenario("http, server killed and started again at once", async (t) => {
  await startCc({ http: 1 }); log({ pane: pane() }); await t("before");
  killServer(); await sleep(1000); await httpUp(); await sleep(20000); await t("20 s after the drop, nothing done by hand");
});
await scenario("http, server down for 90 s", async (t) => {
  await t("before");
  killServer(); await sleep(90000); await httpUp(); await sleep(30000); log({ pane: pane() }); const r = await turn("30 s after it is back, nothing done by hand"); rows["http, server down for 90 s"].push(r);
  if (!r.works) { await type("/mcp reconnect playwright"); await sleep(12000); await t("after /mcp reconnect playwright"); }
});
// tmux wakes its own stopped children, so Claude Code runs under a shell of its own (see startCc).
const freeze = async () => {
  const c = sh("pgrep -x claude | tr '\\n' ' '").trim();
  sh("kill -STOP " + c);
  await sleep(1000); const first = sh("ps -o pid=,stat=,comm= -p " + c.replace(/ /g, ",")).trim();
  await sleep(24000);
  log({ frozen: first, after25s: sh("ps -o pid=,stat=,comm= -p " + c.replace(/ /g, ",")).trim() });
  sh("kill -CONT " + c); await sleep(10000);
};
await scenario("http, Claude Code frozen for 25 s (as a sleeping or overloaded computer)", async (t) => { await t("before"); await freeze(); await t("10 s after it wakes, nothing done by hand"); await t("the call after that"); });
await scenario("stdio, Claude Code frozen for 25 s", async (t) => { killServer(); await startCc({}); await t("before"); await freeze(); await t("10 s after it wakes, nothing done by hand"); });
const noChrome = () => { const n = () => sh("pgrep -fc '[c]hrome.*user-data-dir' || true").trim(); const before = n(); sh("pkill -9 -f '[c]hrome.*user-data-dir'; sleep 2"); return { before, after: n() }; };
await scenario("stdio, only Chrome killed", async (t) => { killServer(); await startCc({}); await t("before"); log({ chromeLeft: noChrome() }); await t("next call"); await t("the call after that"); });
await scenario("stdio, claude -p with several turns, server killed", async () => {
  sh("tmux kill-server"); killServer(); sh("pkill -9 -f 'chrome.*user-data-dir'");
  const p = spawn("claude", ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"], { stdio: ["pipe", "ignore", "inherit"], cwd: mkdtempSync(join(tmpdir(), "cc-")) });
  const ask = async (label) => {
    const n = ++call, id = "toolu_" + n, t = Date.now();
    p.stdin.write(JSON.stringify({ type: "user", message: { role: "user", content: "PLEASE-CALL-" + n } }) + "\n");
    while (!results.has(id) && Date.now() - t < 75000) await sleep(300);
    const r = results.get(id), row = { step: label, works: !!r && !r.error, seconds: +((Date.now() - t) / 1000).toFixed(1), said: r?.text || "no tool result" };
    rows["stdio, claude -p with several turns, server killed"].push(row); log(row); await sleep(1500);
  };
  await ask("before"); killServer(); await sleep(4000); await ask("next call after the drop"); p.kill();
});

const out = { claude: sh("claude --version").trim(), playwrightMcp: VERSION, rows };
writeFileSync("soak-claude-code.json", JSON.stringify(out, null, 1));
console.log(`::notice title=claude code::${JSON.stringify(out).replace(/%/g, "%25").slice(0, 9000)}`);
sh("tmux kill-server; pkill -9 -f playwright-mcp; pkill -9 -f chrome");
process.exit(0);
