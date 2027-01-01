#!/usr/bin/env node
// How often does a browser tool hang, drop or need a restart? One tool per run, several sessions at once.
//
//   CI=true node side-by-side/soak.mjs --tools <folder> --tool pwmcp --mode quiet --minutes 300 [--sessions 3]
//
// --tool  pwmcp | pwmcp-http | pwcli | ab | cdm | ba
// --mode  quiet   the same work at the same pace, with idle stretches; nothing is broken on purpose
//         faults  the same work, and causes triggered on purpose (see FAULTS)
// <folder> is laid out as for sessions.mjs. For a CLEAN machine only: it kills every Chrome.
//
// The rules (the same for every tool):
//   hang     no answer within 60 s on a page that loads normally
//   error    an answer, but a failure, or not the page that was asked for
//   drop     the MCP connection closed, or the tool's background process ended, and the test did not do it
//   after any of them: read the open page (did the tab survive?), then open a page up to 3 times, 5 s apart
//   ("itself"); else start the tool again as its docs say ("restart"); else stop everything ("scratch").
import { createServer } from "node:http";
import { spawn, execFile } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, appendFileSync } from "node:fs";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { tmpdir, platform, cpus, loadavg } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it kills every Chrome. Set CI=true there."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const T = resolve(arg("--tools", "tools")), TOOL = arg("--tool"), MODE = arg("--mode", "quiet");
const MINUTES = Number(arg("--minutes", "8")), N = Number(arg("--sessions", "3")), REPEATS = Number(arg("--repeats", "5"));
const LIMIT = 60000, PACE = 10000, MAC = platform() === "darwin";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const req = createRequire(join(T, "package.json"));
const imp = (p) => import(pathToFileURL(req.resolve(p)).href);
const { Client } = await imp("@modelcontextprotocol/sdk/client/index.js");
const { StdioClientTransport } = await imp("@modelcontextprotocol/sdk/client/stdio.js");
const { StreamableHTTPClientTransport } = await imp("@modelcontextprotocol/sdk/client/streamableHttp.js");

const T0 = Date.now();
const LOG = "soak-events.jsonl";
writeFileSync(LOG, "");
const event = (e) => { const l = JSON.stringify({ at: +((Date.now() - T0) / 60000).toFixed(2), ...e }); appendFileSync(LOG, l + "\n"); console.log(l); };
const short = (e) => String(e?.message || e).replace(/\s+/g, " ").slice(0, 300);

// --- the test site. Each session has its own host (s1.localhost), so each has its own renderer and its own login ---
const go = new Set();
const srv = createServer((q, s) => {
  const u = new URL(q.url, "http://x"), signed = /sid=test/.test(q.headers.cookie || ""), n = u.searchParams.get("n") || "";
  const host = (q.headers.host || "").split(".")[0];
  if (u.pathname === "/never") return; // no answer, ever
  if (u.pathname === "/go") { s.setHeader("content-type", "text/plain"); return s.end(go.has(host) ? "go" : "wait"); }
  if (u.pathname === "/api") { s.setHeader("content-type", "text/plain"); return s.end(String(Date.now())); }
  if (u.pathname === "/slow.svg") { s.setHeader("content-type", "image/svg+xml"); return void setTimeout(() => s.end(`<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><circle r="20" cx="20" cy="20"/></svg>`), 1000); }
  s.setHeader("content-type", "text/html");
  if (u.pathname === "/login") s.setHeader("set-cookie", "sid=test; Max-Age=86400; Path=/");
  const who = signed || u.pathname === "/login" ? "signed-in" : "signed-out";
  const body = {
    "/long": "<table>" + Array.from({ length: 3000 }, (_, i) => `<tr><td>${i}<td>row ${i}`).join("") + "</table>",
    "/app": `<p id="t"></p><ul id="l"></ul><script>setInterval(async()=>{t.textContent=await(await fetch("/api")).text();const e=document.createElement("li");e.textContent=t.textContent;l.append(e);if(l.children.length>50)l.firstChild.remove()},1000)</script>`,
    "/slow": `<img src="/slow.svg?${n}">`,
    "/spin": `<script>const i=setInterval(async()=>{if(await(await fetch("/go")).text()==="go"){clearInterval(i);const e=Date.now()+12000;while(Date.now()<e);}},500)</script>`,
  }[u.pathname] || "<p>plain page</p>";
  const html = `<!doctype html><title>${n}</title><div id="top">WHO ${who} PAGE ${n} <span id="out"></span></div>
<input id="name" aria-label="Name"><button id="save" onclick="out.textContent='SAVED '+document.getElementById('name').value+' END'">Save</button>${body}`;
  if (u.pathname === "/slow") setTimeout(() => s.end(html), 1500); else s.end(html);
});
srv.keepAliveTimeout = 5000;
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const PORT = srv.address().port;

// --- processes ---
const sh = (c, a, o = {}) => new Promise((r) => execFile(c, a, { timeout: 30000, maxBuffer: 1 << 26, ...o }, (e, so, se) => r({ code: e ? (e.code ?? 1) : 0, out: so || "", err: se || "" })));
async function ps() {
  const { out } = await sh("ps", ["-axww", "-o", "pid=,ppid=,time=,command="]);
  return out.split("\n").map((l) => l.match(/^\s*(\d+)\s+(\d+)\s+(\S+)\s+(.*)$/)).filter(Boolean)
    .map(([, pid, ppid, time, cmd]) => ({ pid: +pid, ppid: +ppid, cmd, cpu: time.split(/[-:]/).reduce((a, x) => a * 60 + Number(x), 0) }));
}
const isChrome = (p) => /(Google Chrome|\/(google-)?chrome|chrome-linux|Chromium|Chrome for Testing)/.test(p.cmd) && /--(remote-debugging|type=|user-data-dir)/.test(p.cmd) && !p.cmd.includes(T) && !/crashpad_handler( |$)|^(bash|sh|node) /.test(p.cmd);
const browsers = (l) => l.filter((p) => isChrome(p) && !/--type=/.test(p.cmd));
const renderers = (l) => l.filter((p) => isChrome(p) && /--type=renderer/.test(p.cmd));
// the tool's own processes: anything started from the tools folder, except this script
const own = (l) => l.filter((p) => (p.cmd.includes(T) || /^chrome-devtools-mcp/.test(p.cmd)) && !p.cmd.includes("soak.mjs") && p.pid !== process.pid);
const kill = (l, sig) => { for (const p of l) try { process.kill(p.pid, sig); } catch {} return l.length; };

// --- clients ---
class Mcp {
  constructor(o) { Object.assign(this, o); this.bin = join(T, "node_modules/.bin", this.pw ? "playwright-mcp" : "chrome-devtools-mcp"); }
  async start() {
    this.id = null; this.closed = false;
    const c = (this.c = new Client({ name: "soak", version: "1.0.0" }));
    c.onclose = () => { if (this.c === c && !this.stopping) { this.closed = true; this.onDrop?.("connection closed"); } };
    if (this.http) {
      if (!httpServer.p) await httpServer.start();
      await c.connect(new StreamableHTTPClientTransport(new URL(`http://localhost:${httpServer.port}/mcp`)), { timeout: LIMIT });
    } else await c.connect(new StdioClientTransport({ command: this.bin, args: this.args, env: this.env, cwd: this.cwd, stderr: "ignore" }), { timeout: LIMIT });
  }
  async stop() { this.stopping = true; await Promise.race([this.c?.close().catch(() => {}), sleep(15000)]); this.stopping = false; }
  async call(name, a) {
    const r = await this.c.callTool({ name, arguments: a }, undefined, { timeout: LIMIT + 35000 });
    const t = (r.content || []).filter((x) => x.type === "text").map((x) => x.text).join("\n");
    if (r.isError) throw new Error(t || "isError");
    return t;
  }
  async goto(url) {
    if (this.pw) return this.call("browser_navigate", { url });
    if (!this.id) {
      const t = await this.call("list_pages", {});
      this.id = Number((t.match(/^(\d+): .*\[selected\]/m) || t.match(/^(\d+): /m) || [])[1]);
      if (!this.id) throw new Error("no page id: " + t);
    }
    return this.call("navigate_page", { pageId: this.id, type: "url", url });
  }
  async snapshot() {
    if (this.pw) return this.call("browser_snapshot", {});
    const t = await this.call("take_snapshot", { pageId: this.id });
    this.u = { name: (t.match(/uid=(\S+) textbox "?Name/) || [])[1], save: (t.match(/uid=(\S+) button "?Save/) || [])[1] };
    if (!this.u.name || !this.u.save) throw new Error("no uids in: " + t.slice(0, 400));
  }
  fill(v) { return this.pw ? this.call("browser_type", { target: "#name", element: "Name", text: v }) : this.call("fill", { pageId: this.id, uid: this.u.name, value: v }); }
  click() { return this.pw ? this.call("browser_click", { target: "#save", element: "Save" }) : this.call("click", { pageId: this.id, uid: this.u.save }); }
  read() {
    const f = "() => document.getElementById('top').innerText";
    return this.pw ? this.call("browser_evaluate", { function: f }) : this.call("evaluate_script", { pageId: this.id, function: f });
  }
  async again(lost) { this.id = null; if (this.http && lost) { await this.stop(); await this.start(); return "client reconnected"; } }
  async restart() {
    await this.stop();
    if (this.http) await httpServer.start(); // by hand: the server itself
    await this.start();
  }
}
const httpServer = {
  port: 8931, up: false,
  async start() {
    if (this.p) { this.p.expected = true; try { this.p.kill("SIGKILL"); } catch {} await sleep(1000); }
    const p = (this.p = spawn(join(T, "node_modules/.bin/playwright-mcp"), ["--port", String(this.port), "--isolated"], { stdio: "ignore", cwd: HOME }));
    p.on("exit", () => { if (this.p === p) this.up = false; });
    for (let i = 0; i < 60; i++) { try { await fetch(`http://localhost:${this.port}/mcp`); this.up = true; return; } catch { await sleep(500); } }
    throw new Error("the HTTP server did not start");
  },
};
class Cli {
  constructor(o) { Object.assign(this, o); }
  // in its own process group, so that a command that never ends is killed with its children
  run(a, limit = LIMIT + 35000) {
    return new Promise((res, rej) => {
      const p = spawn(this.bin, a, { env: this.env, cwd: this.cwd, detached: true, stdio: ["ignore", "pipe", "pipe"] });
      let out = "", done = false;
      const end = (f, v) => { if (!done) { done = true; clearTimeout(t); f(v); } };
      const t = setTimeout(() => { try { process.kill(-p.pid, "SIGKILL"); } catch {} end(rej, new Error("NO ANSWER " + a[0])); }, limit);
      p.stdout.on("data", (d) => (out += d)); p.stderr.on("data", (d) => (out += d));
      p.on("error", (e) => end(rej, e));
      // "exit", not "close": a background process may keep the pipe open
      p.on("exit", (code) => setTimeout(() => (code || /^### Error/m.test(out) ? end(rej, new Error(`${a.join(" ").slice(0, 80)}: ${out.slice(0, 400)}`)) : end(res, out)), 50));
    });
  }
  async start() { for (const a of this.cmds.start) await this.run(a, 120000); }
  async stop() { for (const a of this.cmds.stop || []) await this.run(a).catch(() => {}); }
  goto(u) { return this.run(this.cmds.goto(u)); }
  async snapshot() {
    const t = await this.run(this.cmds.snapshot);
    if (!this.cmds.refs) return t;
    this.r = { name: (t.match(/^\W*(e\d+)\s+\S+.*Name\s*$/m) || [])[1], save: (t.match(/^\W*(e\d+)\s+\S+.*Save\s*$/m) || [])[1] };
    if (!this.r.name || !this.r.save) throw new Error("no refs in: " + t.slice(0, 400));
  }
  fill(v) { return this.run(this.cmds.fill(this.r?.name, v)); }
  click() { return this.run(this.cmds.click(this.r?.save)); }
  read() { return this.run(this.cmds.read); }
  async again() {}
  async restart() {
    if (!this.cmds.restart) { await this.stop(); return this.start(); }
    for (const a of this.cmds.restart) { try { await this.run(a, 120000); await this.goto(this.url("/plain", "restart")); return a.join(" "); } catch (e) { event({ restartStep: a.join(" "), error: short(e) }); } }
  }
}

const HOME = mkdtempSync(join(tmpdir(), "soak-"));
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(BROWSER_AUTOMATION_|BAC_|AGENT_BROWSER_|PLAYWRIGHT_)|^CHROME$/.test(k)));
const baEnv = { ...env, BROWSER_AUTOMATION_HOME: join(HOME, "ba"), BROWSER_AUTOMATION_PROFILE: join(HOME, "ba-profile") };
const MAKE = {
  pwmcp: (s) => new Mcp({ ...s, pw: true, args: [] }), // its defaults: a visible browser, a kept profile per workspace
  "pwmcp-http": (s) => new Mcp({ ...s, pw: true, http: true }),
  cdm: (s) => new Mcp({ ...s, args: ["--no-usage-statistics", `--user-data-dir=${join(HOME, "cdm-" + s.n)}`] }),
  pwcli: (s) => new Cli({ ...s, bin: join(T, "node_modules/.bin/playwright-cli"), cmds: {
    start: [[`-s=${s.n}`, "open", "--headed", "--persistent"]], stop: [[`-s=${s.n}`, "close"]], goto: (u) => [`-s=${s.n}`, "goto", u],
    snapshot: [`-s=${s.n}`, "snapshot"], fill: (r, v) => [`-s=${s.n}`, "fill", "#name", v], click: () => [`-s=${s.n}`, "click", "#save"],
    read: [`-s=${s.n}`, "eval", "() => document.getElementById('top').innerText"] } }),
  ab: (s) => new Cli({ ...s, bin: join(T, "ab"), cmds: {
    start: [["--session", s.n, "--restore", "--headed", "open", "about:blank"]], stop: [["--session", s.n, "close"]],
    goto: (u) => ["--session", s.n, "--restore", "--headed", "open", u], snapshot: ["--session", s.n, "snapshot", "-i"],
    fill: (r, v) => ["--session", s.n, "fill", "#name", v], click: () => ["--session", s.n, "click", "#save"], read: ["--session", s.n, "get", "text", "#top"] } }),
  ba: (s) => new Cli({ ...s, env: { ...baEnv, BAC_OWNER: "soak-" + s.n, BAC_OWNER_PID: String(process.pid) }, bin: join(T, "ba"), cmds: {
    refs: true, start: [["launch"]], restart: [["launch"], ["launch", "--restart"]], goto: (u) => ["goto", "-s", s.n, u], snapshot: ["snapshot", "-s", s.n],
    fill: (r, v) => ["fill", "-s", s.n, r, v], click: (r) => ["click", "-s", s.n, r], read: ["read", "-s", s.n, "#top"] } }),
};

// --- the work ---
const count = { commands: 0, rounds: 0, hangs: 0, errors: 0, drops: 0, chromeGone: 0, itself: 0, reconnected: 0, otherSession: 0, restarts: 0, scratch: 0, never: 0, loginLost: 0, tabLost: 0 };
const times = { all: [], afterIdle: [] };
const incidents = [], kinds = ["/plain", "/long", "/app", "/slow"];
let expectGone = false, seq = 0, phase = "start";
const sessions = Array.from({ length: N }, (_, i) => {
  const n = "s" + (i + 1), cwd = join(HOME, "project-" + n);
  mkdirSync(cwd, { recursive: true });
  const url = (path, nonce) => `http://${n}.localhost:${PORT}${path}?n=${nonce}`;
  return { n, url, c: MAKE[TOOL]({ n, cwd, env, url }), rounds: 0, last: "" };
});
for (const s of sessions) s.c.onDrop = (why) => { if (!expectGone) { count.drops++; event({ drop: why, session: s.n, phase }); } };

async function cmd(s, name, f, LIM = LIMIT) {
  const t = Date.now();
  let timer;
  count.commands++;
  try {
    const v = await Promise.race([f(), new Promise((_, j) => { timer = setTimeout(() => j(new Error(`NO ANSWER in ${LIM / 1000} s: ` + name)), LIM); })]);
    times.all.push(Date.now() - t);
    return v;
  } catch (e) {
    const ms = Date.now() - t;
    throw Object.assign(new Error(short(e)), { cmd: name, ms, hang: ms >= LIM - 500 || /NO ANSWER|Request timed out/.test(short(e)) });
  } finally { clearTimeout(timer); }
}
// open a page and read it back: is the tool working?
async function openAndRead(s, path = "/plain") {
  const nonce = `${s.n}x${++seq}`;
  await cmd(s, "goto", () => s.c.goto(s.url(path, nonce)));
  const t = await cmd(s, "read", () => s.c.read());
  if (!t.includes(`PAGE ${nonce} `) && !t.includes(`PAGE ${nonce}`)) throw Object.assign(new Error("wrong page: " + short(t)), { cmd: "read", ms: 0 });
  s.last = nonce;
  return /WHO signed-in/.test(t);
}
async function round(s) {
  const kind = kinds[s.rounds++ % kinds.length], nonce = `${s.n}x${++seq}`;
  await cmd(s, "goto", () => s.c.goto(s.url(kind, nonce)));
  s.last = nonce;
  await cmd(s, "snapshot", () => s.c.snapshot());
  await cmd(s, "fill", () => s.c.fill("v" + nonce));
  await cmd(s, "click", () => s.c.click());
  const t = await cmd(s, "read", () => s.c.read());
  if (!t.includes(`PAGE ${nonce}`) || !t.includes(`SAVED v${nonce} END`)) throw Object.assign(new Error("wrong content: " + short(t)), { cmd: "read", ms: 0 });
  count.rounds++;
  if (!/WHO signed-in/.test(t)) { if (!s.out) { count.loginLost++; event({ loginLost: s.n, phase }); } s.out = false; await login(s); }
}
const login = async (s) => { await cmd(s, "goto", () => s.c.goto(s.url("/login", "login"))); };

let chain = Promise.resolve(); // one person restarts one thing at a time
const serial = (f) => (chain = chain.then(f, f));
let scratches = 0;
async function fromScratch() {
  expectGone = true;
  const l = await ps();
  kill([...own(l), ...browsers(l), ...renderers(l)], "SIGKILL");
  httpServer.up = false; httpServer.p = null;
  await sleep(3000);
  for (const s of sessions) { s.c.closed = true; }
  for (const s of sessions) await Promise.race([s.c.start(), sleep(120000).then(() => { throw new Error("start took over 120 s"); })]);
  generation++;
  expectGone = false;
}
let generation = 0;
async function incident(s, e, extra = {}) {
  const r = { session: s.n, phase, cmd: e.cmd, kind: s.c.closed ? "dropped" : e.hang ? "hang" : "error", ms: e.ms, error: e.message, ...extra }, t = Date.now();
  if (r.kind === "hang") count.hangs++; else if (r.kind === "error") count.errors++;
  const gen = generation;
  try { const was = s.last; r.tabSurvived = (await cmd(s, "probe", () => s.c.read())).includes(`PAGE ${was}`); } catch (x) { r.tabSurvived = false; r.probe = short(x); }
  const works = async () => { try { r.signedIn = await openAndRead(s); return true; } catch (x) { r.lastError = short(x); return false; } };
  const done = (how) => { r.recovered = how; r.seconds = Math.round((Date.now() - t) / 1000); };
  for (let i = 1; i <= 3 && !r.recovered; i++) {
    if (i > 1) await sleep(5000);
    let note;
    try { note = await s.c.again(s.c.closed || /Session not found|fetch failed|ECONN|Not connected/i.test(r.lastError || r.error)); } catch (x) { r.lastError = short(x); }
    if (await works()) { r.tries = i; done(note || "itself"); }
  }
  if (!r.recovered) await serial(async () => {
    try { await s.c.again(true); } catch {}
    if (await works()) return done(generation !== gen ? "other session's restart" : "itself");
    r.beforeRestart = r.lastError;
    expectGone = true;
    try { r.restart = await Promise.race([s.c.restart(), sleep(240000).then(() => { throw new Error("restart took over 240 s"); })]); } catch (x) { r.restartError = short(x); }
    expectGone = false; generation++;
    if (await works()) return done("restart");
    r.afterRestart = r.lastError;
    for (let i = 0; i < 2; i++) { try { await fromScratch(); } catch (x) { r.scratchError = short(x); expectGone = false; } if (await works()) return done("scratch"); }
    done("never"); scratches++;
  });
  const key = { itself: "itself", "client reconnected": "reconnected", "other session's restart": "otherSession", restart: "restarts", scratch: "scratch", never: "never" }[r.recovered];
  count[key]++;
  if (!r.tabSurvived) count.tabLost++;
  if (r.signedIn === false) { count.loginLost++; s.out = true; try { await login(s); } catch {} s.out = false; }
  incidents.push(r); event({ incident: r });
  if (count.never >= 3) { event({ gaveUp: true }); await finish(1); }
  return r;
}
const workRound = async (s, extra) => { try { await round(s); return null; } catch (e) { return incident(s, e, extra); } };
async function work(ms, list = sessions, extra) {
  const until = Date.now() + ms;
  await Promise.all(list.map(async (s) => {
    while (Date.now() < until) { const t = Date.now(); await workRound(s, extra); await sleep(Math.max(0, Math.min(PACE - (Date.now() - t), until - Date.now()))); }
  }));
}

// --- watching the tool's background processes and its Chrome (quiet run) ---
const seen = new Map();
let watching = MODE === "quiet";
async function watch() {
  while (watching) {
    const l = await ps();
    if (l.length) {
      const now = new Map([...own(l).map((p) => [p.pid, ["background process", p.cmd]]), ...browsers(l).map((p) => [p.pid, ["chrome", p.cmd]])]);
      for (const [pid, v] of seen) if (!now.has(pid)) {
        seen.delete(pid);
        if (v.n >= 6 && !expectGone) { if (v.what === "chrome") count.chromeGone++; else if (TOOL !== "pwmcp" && TOOL !== "cdm") count.drops++; event({ gone: v.what, pid, cmd: v.cmd.slice(0, 200), phase }); }
      }
      for (const [pid, [what, c]] of now) { const v = seen.get(pid) || { what, cmd: c, n: 0 }; v.n++; seen.set(pid, v); }
    }
    await sleep(15000);
  }
}

// --- causes, on purpose ---
const faultRows = [];
async function renderer() { // the process of session 1's page: the one that gets busy when told to
  const s = sessions[0];
  go.delete(s.n);
  await openAndRead(s, "/spin");
  go.add(s.n); await sleep(2500);
  const a = new Map(renderers(await ps()).map((p) => [p.pid, p.cpu])); await sleep(4000);
  const b = renderers(await ps()).filter((p) => a.has(p.pid)).map((p) => ({ ...p, used: p.cpu - a.get(p.pid) })).sort((x, y) => y.used - x.used);
  go.delete(s.n);
  if (!b[0] || b[0].used < 2) throw new Error("no busy renderer: " + JSON.stringify(b.slice(0, 3).map((p) => p.used)));
  return b[0];
}
async function chromes(sig) {
  const l = await ps(), b = browsers(l);
  if (!b.length) throw new Error("no chrome found: " + l.filter((p) => /chrome/i.test(p.cmd)).slice(0, 3).map((p) => p.cmd.slice(0, 300)).join(" ;; "));
  kill(b, sig); await sleep(3000);
  const left = (await ps()).filter((p) => b.some((x) => x.pid === p.pid && x.cmd === p.cmd));
  if (left.length) throw new Error(`${left.length} of ${b.length} still there 3 s after ${sig}`);
  return b.length;
}
const FAULTS = {
  "tab process killed": async (row) => { row.killed = kill([await renderer()], "SIGKILL"); },
  "chrome closed": async (row) => { row.killed = await chromes("SIGTERM"); },
  "chrome killed": async (row) => { row.killed = await chromes("SIGKILL"); },
  "tool's background process killed": async (row) => { const o = own(await ps()); if (!o.length) throw new Error("no background process found"); row.killed = kill(o, "SIGKILL"); },
  "page that never answers": async (row) => {
    const t = Date.now(), before = incidents.length;
    const others = work(95000, sessions.slice(1), { during: "never" });
    try { await cmd(sessions[0], "goto never", () => sessions[0].c.goto(sessions[0].url("/never", "never")), 90000); row.answer = "said ok"; } catch (e) { row.answer = e.hang ? "no answer in 90 s" : "error: " + e.message.slice(0, 120); }
    row.answerMs = Date.now() - t;
    await others; row.othersDisturbed = incidents.length - before;
  },
};
async function faults() {
  for (const [name, inject] of Object.entries(FAULTS)) for (let i = 1; i <= REPEATS; i++) {
    phase = name;
    await Promise.all(sessions.map((s) => workRound(s, { calm: true })));
    const row = { fault: name, i };
    expectGone = true;
    try { await inject(row); } catch (e) { row.notInjected = short(e); }
    await sleep(3000);
    for (const s of sessions) if (s.c.closed) row.closed = (row.closed || 0) + 1;
    expectGone = false;
    const t = Date.now();
    row.sessions = (await Promise.all(sessions.map((s) => workRound(s, { fault: name })))).map((r) => (r ? { how: r.recovered, kind: r.kind, s: r.seconds, tab: r.tabSurvived, login: r.signedIn } : { how: "no effect" }));
    row.seconds = Math.round((Date.now() - t) / 1000);
    faultRows.push(row); event({ faultRow: row });
  }
  for (let i = 1; i <= Math.min(2, REPEATS); i++) {
    phase = "heavy load";
    const k = 30 * cpus().length, before = incidents.length, c0 = count.commands;
    const busy = Array.from({ length: k }, () => spawn("sh", ["-c", "while :; do :; done"], { stdio: "ignore" }));
    times.load = []; const at = times.all.length;
    await work((REPEATS > 1 ? 4 : 1) * 60000);
    const load = loadavg()[0].toFixed(0);
    for (const p of busy) p.kill("SIGKILL");
    const during = incidents.slice(before);
    phase = "after load"; const b2 = incidents.length;
    await work(60000);
    const row = { fault: "heavy load", i, load, commands: count.commands - c0, p95: pct(times.all.slice(at), 95), during: during.map((r) => `${r.kind} ${r.cmd} → ${r.recovered}`), after: incidents.slice(b2).map((r) => `${r.kind} ${r.cmd} → ${r.recovered}`) };
    faultRows.push(row); event({ faultRow: row });
  }
}
const pct = (a, p) => { const b = [...a].sort((x, y) => x - y); return b[Math.min(b.length - 1, Math.floor((b.length * p) / 100))] ?? null; };

async function quiet() {
  // pauses of 10, 30 and 60 minutes in five hours; a short run keeps the proportions
  const k = MINUTES / 300, plan = [30, -10, 30, -30, 30, -60, 110];
  for (const m of plan) {
    phase = m < 0 ? `idle ${-m * k} min` : "work";
    event({ phase });
    if (m < 0) {
      await sleep(-m * k * 60000);
      phase = `first command after ${-m * k} min idle`;
      await Promise.all(sessions.map(async (s) => { const t = Date.now(); const r = await workRound(s); times.afterIdle.push({ idle: -m * k, ms: Date.now() - t, ok: !r }); }));
    } else await work(m * k * 60000);
  }
}

async function finish(code = 0) {
  watching = false;
  const v = (await sh("bash", ["-c", MAC ? 'plutil -extract CFBundleShortVersionString raw "/Applications/Google Chrome.app/Contents/Info.plist"' : "google-chrome --version"])).out.trim();
  const byError = {};
  for (const r of incidents) { const key = `${r.phase} | ${r.kind} ${r.cmd} → ${r.recovered}: ${r.error.slice(0, 110)}`; byError[key] = (byError[key] || 0) + 1; }
  const out = { tool: TOOL, mode: MODE, platform: platform(), chrome: v, sessions: N, hours: +((Date.now() - T0) / 3600000).toFixed(2), count, ms: { p50: pct(times.all, 50), p95: pct(times.all, 95), max: pct(times.all, 100) }, afterIdle: times.afterIdle, faults: faultRows, incidents: byError };
  writeFileSync("soak-results.json", JSON.stringify(out, null, 1));
  const esc = (s) => s.replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
  // notices are readable without a sign-in, unlike the job's log
  console.log(`::notice title=soak ${TOOL} ${MODE} ${platform()}::${esc(JSON.stringify({ ...out, faults: undefined, incidents: undefined }))}`);
  const f = JSON.stringify({ faults: faultRows, incidents: byError });
  for (let i = 0; i < f.length && i < 24000; i += 4000) console.log(`::notice title=soak detail ${i / 4000}::${esc(f.slice(i, i + 4000))}`);
  const l = await ps();
  kill([...own(l), ...browsers(l)], "SIGKILL");
  process.exit(code);
}

process.on("unhandledRejection", (e) => event({ unhandled: short(e) }));
try {
  for (const s of sessions) { await s.c.start(); await login(s); }
  event({ started: TOOL, own: own(await ps()).map((p) => p.cmd.slice(0, 120)), browsers: browsers(await ps()).length });
  watch();
  await (MODE === "faults" ? faults() : quiet());
} catch (e) { event({ fatal: short(e) }); console.log(`::error title=soak ${TOOL}::${short(e)}`); await finish(1); }
await finish();
