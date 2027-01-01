#!/usr/bin/env node
// One browser tool, three sessions at once, for hours: how often does it hang, drop or need a restart?
// What counts as what is in README.md. Writes soak-<tool>-<mode>.json.
import { createServer } from "node:http";
import { spawn, execFile } from "node:child_process";
import { mkdirSync, writeFileSync, rmSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { cpus, tmpdir, totalmem, loadavg, release } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it kills every Chrome. Set CI=true there."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const TOOL = arg("--tool"), MODE = arg("--mode", "quiet"), MINUTES = Number(arg("--minutes", "10"));
const BUSY = Number(arg("--busy", "25")), IDLE = Number(arg("--idle", "16")), LONG = Number(arg("--long-idle", "60"));
const REPS = Number(arg("--reps", "3")), LOADS = Number(arg("--loads", "0")), ONLY = arg("--only", ""), LOADMIN = Number(arg("--load-minutes", "4")), HOGS = Number(arg("--hogs", "30"));
const T = resolve(process.env.SOAK_TOOLS || "tools"), OUT = arg("--json", `soak-${TOOL}-${MODE}.json`);
const LIMIT = 90_000, NAMES = ["A", "B", "C"];
const WIN = process.platform === "win32", EXE = WIN ? ".exe" : "";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const t0 = Date.now(), at = () => Math.round((Date.now() - t0) / 1000);
const WORK = join(WIN ? tmpdir() : "/tmp", "soak-work");
rmSync(WORK, { recursive: true, force: true });
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(BROWSER_AUTOMATION_|BAC_|AGENT_BROWSER_|PLAYWRIGHT|SOAK_|CI$|CHROME$)/.test(k)));

// --- what is written down ---
const out = { tool: TOOL, mode: MODE, started: new Date().toISOString(), platform: process.platform, arch: process.arch, os: release(), cores: cpus().length, cpu: cpus()[0]?.model, ramGB: Math.round(totalmem() / 2 ** 30), versions: JSON.parse(process.env.SOAK_VERSIONS || "{}"), rules: { limitMs: LIMIT, sessions: NAMES.length, busy: BUSY, idle: IDLE, longIdle: LONG }, phases: [], events: [], breaks: [], samples: [], commands: [] };
const short = (e) => String(e?.message || e).replace(/\s+/g, " ").slice(0, 500);
const event = (kind, o = {}) => { const e = { at: at(), kind, ...o }; out.events.push(e); console.log(JSON.stringify(e)); };
const save = () => { out.seconds = at(); writeFileSync(OUT, JSON.stringify(out)); };

// --- the site ---
const rows = (n) => Array.from({ length: n }, (_, i) => `<tr><td>${i}</td><td><a href="/form?c=r${i}">Order ${10000 + i}</a></td><td>Customer ${i % 97}</td><td class=v>${(i * 37) % 1000}</td></tr>`).join("");
const TABLE = rows(700), DATA = JSON.stringify(Array.from({ length: 15000 }, (_, i) => ({ id: i, name: "row " + i, tags: ["a", "b", String(i % 13)], v: i * 1.5 })));
const never = new Set();
const srv = createServer((q, s) => {
  const u = new URL(q.url, "http://x"), c = u.searchParams.get("c") || "none", p = u.pathname;
  const who = /sid=test/.test(q.headers.cookie || "") ? "signed-in" : "signed-out";
  const head = `<!doctype html><meta charset=utf-8><title>${c}</title><p>WHO ${p === "/login" ? "signed-in" : who} PAGE ${c} END</p>`;
  const form = `<label>Name <input id=name aria-label="Name" oninput="echo.textContent=this.value"></label> <button onclick="n.textContent=+n.textContent+1">Add one</button><p>COUNT <span id=n>0</span> ENDCOUNT NAME <span id=echo></span> ENDNAME</p>`;
  s.setHeader("content-type", "text/html");
  if (p === "/data.json") { s.setHeader("content-type", "application/json"); return s.end(DATA); }
  if (p === "/login") s.setHeader("set-cookie", "sid=test; Max-Age=864000; Path=/");
  if (p === "/app") // a dashboard: a long table, a chart that redraws, numbers that change, 1 MB of data
    return s.end(`${head}${form}<canvas id=k width=900 height=300></canvas><table>${TABLE}</table><script>
      fetch("/data.json").then(r=>r.json()).then(d=>{window.d=d});const x=k.getContext("2d");let f=0;
      (function draw(){f++;x.clearRect(0,0,900,300);for(let i=0;i<400;i++)x.fillRect(i*2.2,150+100*Math.sin((i+f)/20),2,8);requestAnimationFrame(draw)})();
      const v=[...document.querySelectorAll(".v")];setInterval(()=>{for(let i=0;i<40;i++)v[Math.random()*v.length|0].textContent=Math.random()*1000|0},250)</script>`);
  if (p === "/late") // drawn by script, in parts
    return s.end(`<!doctype html><meta charset=utf-8><title>${c}</title><div id=r>loading</div><template id=t>${head.replace(/^.*?<\/title>/, "")}${form}</template><script>setTimeout(()=>{r.replaceChildren(t.content.cloneNode(true))},600)</script>`);
  if (p === "/slow") return void setTimeout(() => s.end(head + form), 4000);
  if (p === "/fat") return s.end(`${head}<script>window.keep=[];for(let i=0;i<60;i++)keep.push(new Uint8Array(1e7).fill(i+1))</script>`);
  if (p === "/spin") return s.end(`${head}${form}<script>setTimeout(()=>{for(;;);},1500)</script>`);
  if (p === "/dialog") return s.end(`${head}${form}<script>setTimeout(()=>alert("Are you still there?"),1500)</script>`);
  if (p === "/never") { never.add(s); return void s.write(head + form + " ".repeat(5000)); }
  s.end(head + form);
});
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}`;

// --- processes ---
const sh = (c, a, o = {}) => new Promise((r) => execFile(c, a, { timeout: 60_000, maxBuffer: 1 << 26, windowsHide: true, ...o }, (e, so, se) => r({ code: e ? (e.code ?? 1) : 0, killed: !!e?.killed, out: String(so), err: String(se) + (e && !se ? e.message : "") })));
async function procs() {
  let list;
  if (WIN) {
    const r = await sh("powershell", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,WorkingSetSize,CommandLine | ConvertTo-Json -Compress"]);
    if (r.code) return null;
    list = JSON.parse(r.out).map((p) => ({ pid: p.ProcessId, ppid: p.ParentProcessId, mb: p.WorkingSetSize / 2 ** 20, cmd: p.CommandLine || "" }));
  } else {
    const r = await sh("ps", ["-axww", "-o", "pid=,ppid=,rss=,command="]);
    if (r.code) return null;
    list = r.out.split("\n").filter(Boolean).map((l) => { const m = l.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/); return m && { pid: +m[1], ppid: +m[2], mb: +m[3] / 1024, cmd: m[4] }; }).filter(Boolean);
  }
  const chrome = (p) => /(chrome|chromium|Google Chrome( for Testing)?|headless[_-]shell)(\.exe)?"?( |$)/i.test(p.cmd.split(" --")[0] + " ") && !/crashpad_handler/.test(p.cmd.split(" --")[0]) && !p.cmd.includes("node_modules");
  const ours = (p) => p.cmd.includes(T) && p.pid !== process.pid;
  const browser = list.filter((p) => !ours(p) && chrome(p));
  return {
    browserMain: browser.filter((p) => !/--type=/.test(p.cmd) && /user-data-dir|remote-debugging/.test(p.cmd)),
    renderers: browser.filter((p) => /--type=renderer/.test(p.cmd)), browser,
    // a command-line tool's own short runs are this script's children; what stays behind is not
    // (an MCP server may rename its process, so those are found by their number)
    tool: D.mcp ? list.filter((p) => !chrome(p) && (servers().has(p.pid) || servers().has(p.ppid))) : list.filter((p) => ours(p) && p.ppid !== process.pid),
  };
}
const servers = () => new Set(S.map((s) => s.pid));
const kill = (pid, sig = "SIGKILL") => { try { process.kill(pid, sig); } catch {} };

// --- the five tools: each command is one call of run() ---
class Hang extends Error {}
const DRIVERS = {
  "playwright-mcp": { mcp: true, entry: "node_modules/@playwright/mcp/cli.js", args: () => [],
    goto: (s, url) => s.tool("browser_navigate", { url }), text: (s) => s.tool("browser_evaluate", { function: "() => document.body.innerText" }),
    snap: (s) => s.tool("browser_snapshot", {}), click: (s, r) => s.tool("browser_click", { element: "the button", target: r }),
    fill: (s, r, v) => s.tool("browser_type", { element: "the field", target: r, text: v }), shot: (s) => s.tool("browser_take_screenshot", { scale: "css", type: "png" }) },
  "chrome-devtools-mcp": { mcp: true, entry: "node_modules/chrome-devtools-mcp/out/Default/gen/src/bin/chrome-devtools-mcp.js", args: () => ["--isolated", "--no-usage-statistics"],
    async goto(s, url) {
      if (s.page == null) { const t = await s.tool("list_pages", {}); s.page = Number((t.match(/^(\d+): .*\[selected\]/m) || t.match(/^(\d+): /m) || [])[1]); }
      return s.tool("navigate_page", { pageId: s.page, type: "url", url });
    },
    text: (s) => s.tool("evaluate_script", { pageId: s.page, function: "() => document.body.innerText" }), snap: (s) => s.tool("take_snapshot", { pageId: s.page }),
    click: (s, r) => s.tool("click", { pageId: s.page, uid: r }), fill: (s, r, v) => s.tool("fill", { pageId: s.page, uid: r, value: v }), shot: (s) => s.tool("take_screenshot", { pageId: s.page }) },
  "playwright-cli": { bin: (a) => [process.execPath, [join(T, "node_modules/@playwright/cli/playwright-cli.js"), ...a]],
    start: (s) => s.cli([`-s=${s.n}`, "open"]), goto: (s, u) => s.cli([`-s=${s.n}`, "goto", u]), text: (s) => s.cli([`-s=${s.n}`, "eval", "() => document.body.innerText", "--raw"]),
    snap: (s) => s.cli([`-s=${s.n}`, "snapshot", "--raw"]), click: (s, r) => s.cli([`-s=${s.n}`, "click", r]), fill: (s, r, v) => s.cli([`-s=${s.n}`, "fill", r, v]), shot: (s) => s.cli([`-s=${s.n}`, "screenshot"]) },
  "agent-browser": { bin: (a) => [join(T, "ab" + EXE), a],
    start: async (s) => { if (s.ran) await s.cli(["--session", s.n, "close"]).catch(() => {}); s.ran = true; },
    goto: (s, u) => s.cli(["--session", s.n, "open", u]), text: (s) => s.cli(["--session", s.n, "get", "text", "body"]), snap: (s) => s.cli(["--session", s.n, "snapshot"]),
    click: (s, r) => s.cli(["--session", s.n, "click", "@" + r]), fill: (s, r, v) => s.cli(["--session", s.n, "fill", "@" + r, v]), shot: (s) => s.cli(["--session", s.n, "screenshot", join(s.cwd, "shot.png")]) },
  "browser-automation": { bin: (a) => [join(T, "ba" + EXE), a], shared: true,
    start: (s) => s.cli(["launch"]), goto: (s, u) => s.cli(["goto", "-s", s.n, u]), text: (s) => s.cli(["read", "-s", s.n]), snap: (s) => s.cli(["snapshot", "-s", s.n]),
    click: (s, r) => s.cli(["click", "-s", s.n, r]), fill: (s, r, v) => s.cli(["fill", "-s", s.n, r, v]), shot: (s) => s.cli(["screenshot", "-s", s.n, "-o", join(s.cwd, "shot.png")]) },
};
const D = DRIVERS[TOOL];
if (!D) throw new Error("--tool is one of " + Object.keys(DRIVERS).join(", "));
let Client, StdioClientTransport;
if (D.mcp) {
  const req = createRequire(join(T, "package.json")), imp = (p) => import(pathToFileURL(req.resolve(p)).href);
  ({ Client } = await imp("@modelcontextprotocol/sdk/client/index.js"));
  ({ StdioClientTransport } = await imp("@modelcontextprotocol/sdk/client/stdio.js"));
}

let phase = "start", loadOn = false;
class Session {
  constructor(n) { this.n = n; this.k = 0; this.seed = n.charCodeAt(0) * 7919; this.cwd = join(WORK, "project-" + n); mkdirSync(this.cwd, { recursive: true }); }
  rnd() { this.seed = (this.seed * 1103515245 + 12345) % 2147483648; return this.seed / 2147483648; }
  async tool(name, a) {
    if (!this.c) throw new Error("not connected");
    try {
      const r = await this.c.callTool({ name, arguments: a }, undefined, { timeout: LIMIT, maxTotalTimeout: LIMIT });
      const t = (r.content || []).filter((x) => x.type === "text").map((x) => x.text).join("\n");
      if (r.isError) throw new Error(t || "isError");
      return t;
    } catch (e) { if (e?.code === -32001) throw new Hang(`${name}: no answer in ${LIMIT / 1000} s`); throw e; }
  }
  async cli(a) {
    const [c, args] = D.bin(a), r = await sh(c, args, { env, cwd: this.cwd, timeout: LIMIT, killSignal: "SIGKILL" });
    if (r.killed) throw new Hang(`${a.join(" ").slice(0, 80)}: no answer in ${LIMIT / 1000} s ${r.out} ${r.err}`);
    if (r.code) throw new Error(`${a.join(" ").slice(0, 80)}: exit ${r.code} ${r.err} ${r.out}`);
    return r.out;
  }
  // one command, timed and written down
  async do(op, ...a) {
    const t = Date.now(), c = { s: this.n, at: at(), op, phase };
    try { const r = await D[op](this, ...a); c.ms = Date.now() - t; out.commands.push(c); return r; }
    catch (e) { c.ms = Date.now() - t; c.bad = e instanceof Hang ? "hang" : "error"; c.why = short(e); out.commands.push(c); throw e; }
  }
  async start() {
    this.page = null;
    if (!D.mcp) return this.do("start");
    await this.stop();
    const c = new Client({ name: "soak", version: "1.0.0" }), tr = new StdioClientTransport({ command: process.execPath, args: [join(T, D.entry), ...D.args(this)], env, cwd: this.cwd, stderr: "ignore" });
    c.onclose = () => { if (this.c === c) { this.c = null; if (!this.expect) event("server-exit", { s: this.n, phase }); } };
    await c.connect(tr, { timeout: LIMIT });
    this.c = c; this.pid = tr.pid;
  }
  async stop() { const c = this.c; this.c = null; await Promise.race([c?.close().catch(() => {}), sleep(10_000)]); }
  async login() { await this.do("goto", `${SITE}/login?c=login${this.n}`); this.last = "login" + this.n; }
  seen(t) {
    const page = (t.match(/PAGE (\w+) END/) || [])[1], who = (t.match(/WHO (signed-\w+)/) || [])[1];
    return { page, who, count: Number((t.match(/COUNT\s+(\d+)\s+ENDCOUNT/) || [])[1]), name: (t.match(/NAME\s+(\S*)\s*ENDNAME/) || [])[1] };
  }
  async look() {
    let v = this.seen(await this.do("text"));
    for (let i = 0; !v.page && i < 3; i++) { await sleep(1000); v = this.seen(await this.do("text")); } // a page still drawing itself
    if (v.page !== this.last) throw Object.assign(new Error(`lost page: wanted ${this.last}, saw ${v.page}`), { lost: true });
    return v;
  }
  async open(path) { this.last = `${this.n}${++this.k}`; await this.do("goto", `${SITE}${path}?c=${this.last}`); return this.look(); }
}
const S = NAMES.map((n) => new Session(n));
const ref = (snap, name) => {
  const l = snap.split("\n").find((x) => x.includes(name) && /(ref=|uid=|\be\d+\b)/.test(x) && (name === "Name" ? /textbox|input/i : /button/i).test(x));
  const m = l && (l.match(/ref=(\w+)/) || l.match(/uid=(\S+)/) || l.match(/\b(e\d+)\b/));
  if (!m) throw new Error(`no "${name}" in the snapshot (${snap.length} characters): ${snap.slice(0, 200)}`);
  return m[1];
};

// after a failure: retry, reopen, restart, kill. Gives the step that helped.
async function recover(s, again, path = "/form") {
  const t = Date.now(), tries = [], done = (how) => ({ how, ms: Date.now() - t, tries });
  const attempt = async (how, f) => { try { await f(); return true; } catch (e) { tries.push({ how, why: short(e), hang: e instanceof Hang }); return false; } };
  const fresh = async () => { s.page = D.mcp ? null : s.page; const v = await s.open(path); s.signed = v.who === "signed-in"; };
  await sleep(3000);
  if (again && await attempt("retry", again)) return done("retry");
  for (let i = 0; i < 2; i++) { if (await attempt("reopen", fresh)) return done("reopen"); await sleep(5000); }
  if (await attempt("restart", async () => { await s.start(); await fresh(); })) return done("restart");
  if (await attempt("kill", async () => { await killTool(s); await s.start(); await fresh(); })) return done("kill");
  return done("nothing");
}
async function killTool(s) {
  const p = await procs(); if (!p) return;
  for (const x of S) x.expect = true;
  const mine = (x) => D.shared || !s || new RegExp(`project-${s.n}\\b`).test(x.cmd) || x.pid === s.pid;
  for (const x of [...p.tool, ...p.browser]) if (mine(x)) kill(x.pid);
  await sleep(2000);
  for (const x of S) x.expect = false;
  await known();
}

// one piece of work, as an agent does it: open, read, snapshot, click, fill, read, screenshot
const PAGES = ["/app", "/form", "/late", "/slow"];
async function task(s, pace = true) {
  const path = PAGES[s.k % PAGES.length], wait = () => (pace ? sleep(500 + s.rnd() * 2500) : sleep(200));
  let snap, step = "open";
  const steps = {
    open: async () => { const v = await s.open(path); if (v.who !== "signed-in") throw Object.assign(new Error("signed out"), { signedOut: true }); },
    click: async () => { snap = await s.do("snap"); await wait(); await s.do("click", ref(snap, "Add one")); },
    counted: async () => { const v = await s.look(); if (!(v.count >= 1)) throw new Error("the click did nothing: COUNT " + v.count); },
    fill: async () => { snap = await s.do("snap"); await wait(); await s.do("fill", ref(snap, "Name"), "ada" + s.k); },
    filled: async () => { const v = await s.look(); if (v.name !== "ada" + s.k) throw new Error("the field holds " + v.name); },
    shot: () => s.do("shot"),
  };
  for (step of Object.keys(steps)) {
    try { await steps[step](); } catch (e) {
      const ev = { s: s.n, phase, step, path, why: short(e), what: e instanceof Hang ? "hang" : e.lost ? "lost-page" : e.signedOut ? "lost-login" : "error", load: +loadavg()[0].toFixed(1) };
      if (e.signedOut) { await s.login().catch(() => {}); event("failure", { ...ev, how: "login" }); return; }
      const r = await recover(s, steps[step], path);
      event("failure", { ...ev, ...r });
      if (r.how !== "retry") { await s.login().catch(() => {}); return; }
    }
    await wait();
  }
  out.tasks = (out.tasks || 0) + 1;
  for (const f of readdirSync(s.cwd)) if (/^\.playwright|^page-.*png$/.test(f)) rmSync(join(s.cwd, f), { recursive: true, force: true });
}

// --- who is running, every 20 seconds: a process gone that nobody killed is an exit ---
let base = null, watching = true;
const seen = new Map(); // in how many looks: a helper that lives a moment is not a daemon
const ids = (l) => new Set(l.map((p) => p.pid));
async function known() { const p = await procs(); if (p) base = { tool: ids(p.tool), browser: ids(p.browserMain) }; return p; }
async function watch() {
  for (let i = 0; watching; i++) {
    await sleep(20_000);
    if (phase === "break") continue; // the breaks look for themselves
    const b = base, p = await procs();
    if (!p || b !== base) continue;
    const now = { tool: ids(p.tool), browser: ids(p.browserMain) };
    for (const k of ["tool", "browser"]) for (const pid of now[k]) seen.set(pid, (seen.get(pid) || 0) + 1);
    if (b) for (const k of ["tool", "browser"]) for (const pid of b[k]) if (!now[k].has(pid) && seen.get(pid) >= 2 && !(D.mcp && k === "tool")) event(k === "tool" ? "daemon-exit" : "browser-exit", { pid, phase });
    base = now;
    if (i % 3 === 0) out.samples.push({ at: at(), phase, toolMB: Math.round(p.tool.reduce((a, x) => a + x.mb, 0)), browserMB: Math.round(p.browser.reduce((a, x) => a + x.mb, 0)), renderers: p.renderers.length, tools: p.tool.length, load: +loadavg()[0].toFixed(1) });
    if (i % 15 === 0) save();
  }
}
const busy = (until) => Promise.all(S.map(async (s) => { while (Date.now() < until) { await task(s); await sleep(2000 + s.rnd() * 6000); } }));
const mark = (name) => { phase = name; out.phases.push({ at: at(), name }); console.log(`-- ${at()} s: ${name}`); };

// --- breaking it on purpose ---
async function load(on) {
  if (on) { load.p = Array.from({ length: cpus().length * HOGS }, () => WIN ? spawn(process.execPath, ["-e", "for(;;);"], { stdio: "ignore" }) : spawn("/bin/sh", ["-c", "while :; do :; done"], { stdio: "ignore" })); loadOn = true; await sleep(5000); }
  else { for (const p of load.p || []) p.kill("SIGKILL"); load.p = []; loadOn = false; await sleep(10_000); }
}
const BREAKS = {
  "browser killed": async () => { for (const p of (await procs()).browserMain) kill(p.pid); },
  "browser quit": async () => { for (const p of (await procs()).browserMain) WIN ? await sh("taskkill", ["/PID", String(p.pid)]) : kill(p.pid, "SIGTERM"); },
  "server or daemon killed": async () => { for (const p of (await procs()).tool) kill(p.pid); },
  "tab's process killed": async () => { await S[0].open("/fat"); await sleep(2000); const r = (await procs()).renderers.sort((a, b) => b.mb - a.mb)[0]; kill(r.pid); return { victim: "A", mb: Math.round(r.mb) }; },
  "page hogs the processor": async () => { await S[0].open("/spin"); return { victim: "A" }; },
  "page never finishes loading": async () => { const s = S[0], t = Date.now(); s.last = `A${++s.k}`; let g = "ok"; try { await s.do("goto", `${SITE}/never?c=${s.last}`); } catch (e) { g = (e instanceof Hang ? "hang: " : "error: ") + short(e); } return { victim: "A", goto: g, gotoMs: Date.now() - t }; },
  "page with an open dialog": async () => { await S[0].open("/dialog"); return { victim: "A" }; },
};
async function healthy() { // every session works and is signed in before the next break
  for (const s of never) s.destroy(); never.clear();
  await Promise.all(S.map(async (s) => {
    for (let i = 0; i < 3; i++) {
      try { await s.login(); const v = await s.open("/form"); if (v.who === "signed-in") return; } catch {}
      const r = await recover(s, null); if (r.how === "nothing") event("stuck", { s: s.n, tries: r.tries });
    }
  }));
  await known();
}
async function breaks() {
  for (let rep = 1; rep <= REPS; rep++) for (const [name, f] of Object.entries(BREAKS)) {
    if (ONLY && !name.includes(ONLY)) continue;
    mark("between"); await healthy(); mark("break");
    const b = { name, rep, at: at(), sessions: {} };
    for (const s of S) s.expect = true;
    try { b.did = await f() || {}; } catch (e) { b.did = { error: short(e) }; }
    await sleep(3000);
    await Promise.all(S.map(async (s) => {
      const r = b.sessions[s.n] = {}, t = Date.now();
      // first what an agent would do next: read the page it has open
      try { const v = await s.look(); r.read = "ok"; r.signed = v.who === "signed-in"; } catch (e) { r.read = e instanceof Hang ? "hang" : e.lost ? "lost-page" : "error"; r.why = short(e); }
      r.readMs = Date.now() - t;
      const g = await recover(s, async () => { s.signed = null; const v = await s.open("/form"); s.signed = v.who === "signed-in"; });
      Object.assign(r, { how: g.how === "retry" ? "next page" : g.how, backMs: Date.now() - t, tries: g.tries, login: s.signed });
    }));
    for (const s of S) s.expect = false;
    out.breaks.push(b); console.log(JSON.stringify(b)); save();
  }
  for (let rep = 1; rep <= LOADS; rep++) {
    mark("between"); await healthy(); mark("load");
    await load(true); await busy(Date.now() + LOADMIN * 60_000);
    const la = loadavg()[0]; await load(false); mark("after load");
    const b = { name: "heavy load", rep, at: at(), load: +la.toFixed(0), sessions: {} };
    await Promise.all(S.map(async (s) => { const t = Date.now(); try { await s.open("/form"); b.sessions[s.n] = { how: "next page", backMs: Date.now() - t }; } catch (e) { const g = await recover(s, null); b.sessions[s.n] = { how: g.how, why: short(e), backMs: Date.now() - t, tries: g.tries }; } }));
    out.breaks.push(b); console.log(JSON.stringify(b)); save();
  }
}

// --- go ---
for (const sig of ["SIGTERM", "SIGINT"]) process.on(sig, () => { event("stopped", { sig }); save(); process.exit(1); });
mark("start");
if (D.shared) await S[0].start(); // one Chrome for everybody, started once
await Promise.all(S.map(async (s) => { if (!D.shared) await s.start(); await s.login(); }));
await known(); watch();
if (MODE === "quiet") {
  const end = t0 + MINUTES * 60_000;
  let long = false;
  while (Date.now() < end) {
    mark("busy"); await busy(Math.min(end, Date.now() + BUSY * 60_000));
    if (Date.now() >= end) break;
    const l = !long && Date.now() - t0 > (end - t0) * 0.4; if (l) long = true;
    const idle = Math.min((l ? LONG : IDLE) * 60_000, end - Date.now() - 5 * 60_000); // always ends busy
    if (idle > 0) { mark(l ? "long idle" : "idle"); await sleep(idle); }
  }
} else { mark("busy"); await busy(Date.now() + 3 * 60_000); await breaks(); }
mark("end"); watching = false; save();
await Promise.all(S.map((s) => s.stop()));
await killTool(null);
const bad = out.commands.filter((c) => c.bad).length;
console.log(`${TOOL} ${MODE}: ${out.commands.length} commands, ${bad} bad, ${out.tasks || 0} tasks, ${out.events.length} events, ${Math.round(at() / 60)} min`);
process.exit(0);
