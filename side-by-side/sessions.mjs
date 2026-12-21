#!/usr/bin/env node
// Two agents side by side: for each tool and each way of running it, start two clients at the same
// time on one machine and note, for each, whether it started, whether it has the login, whether each
// keeps its own page, whether the login is still there after a restart, and what came to the front.
//
//   node side-by-side/sessions.mjs --tools <folder> [--only <substring>] [--json out.json]
//
// <folder>/node_modules holds @playwright/mcp, @playwright/cli, chrome-devtools-mcp and
// @modelcontextprotocol/sdk; <folder>/ba and <folder>/ab are the two native binaries.
// For a CLEAN machine (a CI runner): every route gets a throwaway folder, and between routes every
// Chrome on the machine is stopped, so it refuses to run without CI=true.
import { createServer } from "node:http";
import { spawn, execFile } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, existsSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { tmpdir, platform } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it stops every Chrome between routes. Set CI=true there."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const T = resolve(arg("--tools", "tools")), ONLY = arg("--only", ""), OUT = arg("--json", "sessions-results.json");
const MAC = platform() === "darwin";
const EXT = "mmlmfjhmonkocbjadbfplnigmagldckm"; // the Playwright Extension in the Chrome Web Store
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const req = createRequire(join(T, "package.json"));
const imp = (p) => import(pathToFileURL(req.resolve(p)).href);
const { Client } = await imp("@modelcontextprotocol/sdk/client/index.js");
const { StdioClientTransport } = await imp("@modelcontextprotocol/sdk/client/stdio.js");

// --- the test site: a login that sets a persistent cookie, and a page that says who you are ---
let beats = [];
const srv = createServer((q, s) => {
  const u = new URL(q.url, "http://x"), signed = /sid=test/.test(q.headers.cookie || "");
  s.setHeader("content-type", "text/html");
  if (u.pathname === "/beat") { beats.push(u.searchParams.get("v")); return s.end("ok"); }
  if (u.pathname === "/login") { s.setHeader("set-cookie", "sid=test; Max-Age=86400; Path=/"); return s.end("<title>login</title><p>WHO signed-in PAGE login"); }
  if (u.pathname === "/user") return s.end(`<title>the person's tab</title><p>the person's tab<script>
    const b=()=>fetch("/beat?v="+document.visibilityState);b();document.addEventListener("visibilitychange",b)</script>`);
  s.end(`<title>${u.searchParams.get("c")}</title><p>WHO ${signed ? "signed-in" : "signed-out"} PAGE ${u.searchParams.get("c")} END`);
});
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}`;
const parse = (t) => {
  const v = { who: (t.match(/WHO (signed-\w+)/) || [])[1], page: (t.match(/PAGE (\w+)/) || [])[1] };
  if (!v.page) throw new Error("no test page in: " + t.slice(0, 200));
  return v;
};

// --- which app is in front, sampled all the time ---
const front = [];
let sampling = true;
const sh = (c, a, o = {}) => new Promise((r) => execFile(c, a, { timeout: 90000, maxBuffer: 1 << 24, ...o }, (e, so, se) => r({ code: e ? (e.code ?? 1) : 0, out: so, err: se + (e && !se ? String(e.message) : "") })));
async function frontApp() {
  if (MAC) {
    const a = (await sh("lsappinfo", ["front"])).out.trim();
    return ((await sh("lsappinfo", ["info", "-only", "name", a])).out.match(/"([^"]*)"\s*$/) || [])[1] || "?";
  }
  return ((await sh("bash", ["-c", "xprop -id $(xdotool getactivewindow) WM_CLASS"])).out.match(/"([^"]*)"\s*$/) || [])[1] || "none";
}
(async () => { while (sampling) { front.push([Date.now(), await frontApp()]); await sleep(150); } })();
const OTHER = MAC ? "TextEdit" : "XTerm";
let xterm;
async function otherAppFront() {
  if (MAC) await sh("open", ["-a", "TextEdit"]);
  else {
    if (!xterm) { xterm = spawn("xterm", ["-geometry", "40x10+0+0"], { stdio: "ignore" }); await sleep(1500); }
    await sh("bash", ["-c", "xdotool search --class xterm windowactivate"]);
  }
  await sleep(1500);
  return frontApp();
}
const tookFront = (t0, t1) => [...new Set(front.filter(([t, n]) => t >= t0 && t <= t1 && n !== OTHER).map(([, n]) => n))];

async function killAll() {
  for (const s of ["TERM", "KILL"]) {
    for (const m of ["Google Chrome", "google-chrome", "/opt/google/chrome", "Chromium", "chrome-headless", "playwright-core", "node_modules/@playwright", "chrome-devtools-mcp", join(T, "ab"), join(T, "ba")])
      await sh("pkill", [`-${s}`, "-f", "--", m]);
    await sleep(1200);
  }
}
const cleanEnv = (home, extra = {}) => ({
  ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(BROWSER_AUTOMATION_|BAC_|AGENT_BROWSER_|PLAYWRIGHT_MCP)|^CHROME$/.test(k))), HOME: home, ...extra,
});

// --- clients: start(), goto(path) -> page text, read() -> page text, stop() ---
class Mcp {
  constructor(pw, args, env, cwd) { Object.assign(this, { pw, args, env, cwd }); }
  async start() {
    const bin = join(T, "node_modules/.bin", this.pw ? "playwright-mcp" : "chrome-devtools-mcp");
    this.c = new Client({ name: "side-by-side", version: "1.0.0" });
    await this.c.connect(new StdioClientTransport({ command: bin, args: this.args, env: this.env, cwd: this.cwd, stderr: "ignore" }));
  }
  async call(name, a) {
    const r = await this.c.callTool({ name, arguments: a }, undefined, { timeout: 75000 });
    const t = (r.content || []).filter((x) => x.type === "text").map((x) => x.text).join("\n");
    if (r.isError) throw new Error(t.slice(0, 500));
    return t;
  }
  async goto(p) {
    if (this.pw) await this.call("browser_navigate", { url: SITE + p });
    else {
      if (!this.id) {
        const t = await this.call("list_pages", {});
        this.id = Number((t.match(/^(\d+): .*\[selected\]/m) || t.match(/^(\d+): /m) || [])[1]);
      }
      await this.call("navigate_page", { pageId: this.id, type: "url", url: SITE + p });
    }
    return this.read();
  }
  read() {
    return this.pw ? this.call("browser_evaluate", { function: "() => document.body.innerText" })
      : this.call("evaluate_script", { pageId: this.id, function: "() => document.body.innerText" });
  }
  async stop() { await this.c?.close().catch(() => {}); }
}
class Cli {
  constructor(bin, env, cwd, o) { Object.assign(this, { bin, env, cwd, o }); }
  async run(a) {
    const r = await sh(this.bin, a, { env: this.env, cwd: this.cwd });
    if (r.code) throw new Error(`${a.join(" ")}: ${(r.err + r.out).slice(0, 500)}`);
    return r.out;
  }
  async start() { if (this.o.start) await this.run(this.o.start); }
  async goto(p) { await this.run(this.o.open(SITE + p, !this.opened)); this.opened = true; return this.read(); }
  read() { return this.run(this.o.read); }
  async stop() { if (this.o.stop) await this.run(this.o.stop).catch(() => {}); }
}
const mcp = (pw, ...a) => (x) => new Mcp(pw, a.map(x.sub), x.env, x.cwd);
const pwmcp = (...a) => mcp(true, ...a);
const cdmcp = (...a) => mcp(false, ...a, "--no-usage-statistics");
const pwcli = (extra, attach) => (x) => new Cli(join(T, "node_modules/.bin/playwright-cli"), x.env, x.cwd, {
  start: attach && [`-s=${x.n}`, "attach", ...attach.map(x.sub)],
  open: (u, first) => (first && !attach ? [`-s=${x.n}`, "open", u, ...extra] : [`-s=${x.n}`, "goto", u]),
  read: [`-s=${x.n}`, "eval", "() => document.body.innerText"],
  stop: [`-s=${x.n}`, attach ? "detach" : "close"],
});
const agentb = (...a) => (x) => new Cli(join(T, "ab"), x.env, x.cwd, {
  open: (u) => [...a, "--session", x.n, "open", u], read: [...a, "--session", x.n, "get", "text", "body"], stop: ["--session", x.n, "close"],
});
const ba = () => (x) => new Cli(join(T, "ba"), x.env, x.cwd, { open: (u) => ["goto", "-s", x.n, u], read: ["read", "-s", x.n] });
// Chrome started by browser-automation uses the real keychain, which a throwaway HOME does not have on macOS;
// its data and its profile are throwaway anyway
const baEnv = (home) => ({ BROWSER_AUTOMATION_HOME: join(home, "ba"), BROWSER_AUTOMATION_PROFILE: join(home, "ba-profile") });

// --- a Chrome the person already has open and is signed in to (the attach routes) ---
async function evaluate(ws, expression) {
  const s = new WebSocket(ws);
  await new Promise((r, j) => { s.onopen = r; s.onerror = (e) => j(new Error("NOT TESTED: devtools on the extension page: " + (e.message || ""))); });
  const m = await new Promise((r) => {
    s.onmessage = (e) => { const d = JSON.parse(e.data); if (d.id === 1) r(d); };
    s.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression, returnByValue: true } }));
  });
  s.close();
  return m.result?.result?.value;
}
async function personsChrome(home, extension) {
  const dir = join(home, "persons-profile");
  mkdirSync(dir, { recursive: true });
  const flags = [`--user-data-dir=${dir}`, "--remote-debugging-port=9222", "--no-first-run", "--no-default-browser-check", "--password-store=basic", "--use-mock-keychain", "--window-size=900,650", "--window-position=300,200", `${SITE}/login`];
  const [c, a] = MAC ? ["open", ["-na", "Google Chrome", "--args", ...flags]] : ["google-chrome", flags];
  const ch = spawn(c, a, { stdio: ["ignore", "ignore", "pipe"], detached: true });
  let said = "";
  ch.stderr.on("data", (d) => { said = (said + d).slice(-600); });
  ch.unref(); ch.stderr.unref?.();
  const j = async (p, o) => (await fetch(`http://127.0.0.1:9222${p}`, o)).json();
  for (let i = 0; ; i++) {
    try { await j("/json/version"); break; } catch { 
      if (i > 150) {
        if (MAC) await sh("screencapture", ["-x", `sessions-chrome-${Date.now()}.png`]);
        const ps = (await sh("bash", ["-c", "ps axo pid,command | grep -i 'user-data-dir' | grep -v -e '--type=' -e grep | cut -c1-300"])).out;
        throw new Error("the person's Chrome did not start: " + said + ps);
      }
      await sleep(500);
    }
  }
  let token = "";
  if (extension) {
    const at = join(dir, "Default/Extensions", EXT);
    for (let i = 0; i < 60 && !existsSync(at); i++) await sleep(1000);
    if (!existsSync(at)) throw new Error("NOT TESTED: the extension could not be installed here");
    await sleep(3000);
    const t = await j(`/json/new?chrome-extension://${EXT}/manage.html`, { method: "PUT" });
    await sleep(3000);
    const v = JSON.parse((await evaluate(t.webSocketDebuggerUrl, "JSON.stringify({url:location.href,text:document.body.innerText,ls:location.protocol==='chrome-extension:'?{...localStorage}:{}})")) || "{}");
    token = v.ls?.["auth-token"] || (v.text?.match(/TOKEN=(\S+)/) || [])[1] || "";
    if (!token) throw new Error("NOT TESTED: no extension token; " + JSON.stringify({ keys: Object.keys(v.ls || {}), url: v.url, text: (v.text || "").slice(0, 200) }));
    await fetch(`http://127.0.0.1:9222/json/close/${t.id}`);
  }
  const u = await j(`/json/new?${SITE}/user`, { method: "PUT" });
  await fetch(`http://127.0.0.1:9222/json/activate/${u.id}`);
  await sleep(1000);
  return token;
}

const PERSON = "--user-data-dir={home}/persons-profile";
const ROUTES = [
  ["Playwright MCP", "plain, both in one workspace", pwmcp()],
  ["Playwright MCP", "plain, each in its own workspace", pwmcp(), { cwds: true }],
  ["Playwright MCP", "--isolated", pwmcp("--isolated")],
  ["Playwright MCP", "--user-data-dir, one each", pwmcp("--user-data-dir={home}/profile-{n}")],
  ["Playwright MCP", "--extension --session-name", pwmcp("--extension", PERSON, "--session-name={n}"), { attach: "ext" }],
  ["Playwright MCP", "--extension --session-name --background", pwmcp("--extension", PERSON, "--session-name={n}", "--background"), { attach: "ext" }],
  ["Playwright CLI", "-s=name (headless, its default)", pwcli([])],
  ["Playwright CLI", "-s=name --headed --persistent", pwcli(["--headed", "--persistent"])],
  ["Playwright CLI", "attach --extension=chrome", pwcli([], ["--extension=chrome", "--config={home}/pwcli.json"]), { attach: "ext" }],
  ["agent-browser", "--session (headless, its default)", agentb()],
  ["agent-browser", "--session --headed", agentb("--headed")],
  ["agent-browser", "--session --auto-connect", agentb("--auto-connect"), { attach: "port" }],
  ["agent-browser", "--session --auto-connect --pin-tab", agentb("--auto-connect", "--pin-tab"), { attach: "port" }],
  ["agent-browser", "--session --cdp 9222 --pin-tab", agentb("--cdp", "9222", "--pin-tab"), { attach: "port" }],
  ["Chrome DevTools MCP", "plain", cdmcp()],
  ["Chrome DevTools MCP", "--isolated", cdmcp("--isolated")],
  ["browser-automation", "-s name", ba(), { ba: true }],
];

const results = [];
for (const [i, [tool, route, make, o = {}]] of ROUTES.entries()) {
  if (ONLY && !`${tool} ${route}`.includes(ONLY)) continue;
  await killAll();
  const home = mkdtempSync(join(tmpdir(), "sbs-")), cwd = join(home, "project");
  mkdirSync(cwd);
  writeFileSync(join(home, "pwcli.json"), JSON.stringify({ browser: { userDataDir: join(home, "persons-profile") } }));
  if (tool === "agent-browser") { // its own Chrome (agent-browser install), with no sessions from an earlier route
    mkdirSync(join(home, ".agent-browser"));
    symlinkSync(join(process.env.HOME, ".agent-browser/browsers"), join(home, ".agent-browser/browsers"));
  }
  const r = { tool, route, A: {}, B: {} }, c = {};
  let token = "";
  beats = [];
  const mk = (n) => {
    const w = o.cwds ? join(home, "project-" + n) : cwd;
    mkdirSync(w, { recursive: true });
    const env = cleanEnv(o.ba ? process.env.HOME : home, baEnv(home));
    if (token) env.PLAYWRIGHT_MCP_EXTENSION_TOKEN = token;
    // agent-browser keeps a session's state outside HOME: a new name per route, or it finds the last route's tab
    return make({ n: tool === "agent-browser" ? `${n}${i}` : n, env, cwd: w, sub: (s) => s.replaceAll("{home}", home).replaceAll("{n}", n) });
  };
  const step = async (n, name, f) => {
    const t = Date.now();
    try { r[n][name] = { ...parse(await f()), ms: Date.now() - t }; } catch (e) { r[n][name] = { error: String(e.message || e).replace(/\s+/g, " ").slice(0, 400) }; }
    r[n][name].front = tookFront(t, Date.now());
  };
  try {
    if (o.attach) token = await personsChrome(home, o.attach === "ext");
    if (o.ba) { // its own Chrome, already up, with the person's tab in front
      for (const a of [["launch"], ["goto", "-s", "user", SITE + "/user"], ["focus", "--raise", "-s", "user"]]) {
        const q = await sh(join(T, "ba"), a, { env: cleanEnv(process.env.HOME, baEnv(home)), cwd });
        if (q.code) throw new Error(a[0] + ": " + q.err + q.out);
      }
    }
    await sleep(1000);
    r.personsTabShown = beats.at(-1); // before another app comes to the front
    r.frontBefore = await otherAppFront();
    const before = beats.length, t0 = Date.now();
    r.personsTabBefore = beats.at(-1);
    c.A = mk("A"); c.B = mk("B");
    await step("A", "first", async () => { await c.A.start(); return c.A.goto(o.attach ? "/who?c=A1" : "/login"); });
    await step("B", "first", async () => { await c.B.start(); return c.B.goto("/who?c=B1"); });
    // both at once, then each reads its own page back
    await Promise.all([step("A", "second", () => c.A.goto("/who?c=A2")), step("B", "second", () => c.B.goto("/who?c=B2"))]);
    await step("A", "readback", () => c.A.read());
    await step("B", "readback", () => c.B.read());
    r.front = tookFront(t0, Date.now());
    if (o.attach || o.ba) r.personsTabAfter = beats.slice(before);
    await c.B.stop(); await c.A.stop(); await sleep(2500);
    if (o.ba) { await sh(join(T, "ba"), ["launch", "--restart"], { env: cleanEnv(process.env.HOME, baEnv(home)), cwd }); }
    if (!o.attach) {
      const a = mk("A");
      await step("A", "restarted", async () => { await a.start(); return a.goto("/who?c=A3"); });
      await a.stop();
    }
  } catch (e) { r.error = String(e.message || e).slice(0, 500); }
  results.push(r);
  console.log(JSON.stringify(r));
  writeFileSync(OUT, JSON.stringify({ date: new Date().toISOString(), platform: platform(), results }, null, 1));
}
sampling = false;
await killAll();
xterm?.kill();

const clean = (s) => s.replace(/\s+/g, " ").replaceAll("|", "/");
const cell = (x) => (!x ? "" : x.error ? "✗ " + clean(x.error).slice(0, 110) : `${x.who} (${x.page})`);
console.log("\n| Tool | Route | A first | B first | A, B read back | A after restart | Came to front | Person's tab |\n|---|---|---|---|---|---|---|---|");
for (const r of results)
  console.log(`| ${r.tool} | ${r.route} | ${r.error ? "✗ " + clean(r.error).slice(0, 160) : cell(r.A.first)} | ${cell(r.B.first)} | ${cell(r.A.readback)}, ${cell(r.B.readback)} | ${cell(r.A.restarted)} | ${(r.front || []).join(", ") || "nothing"} | ${r.personsTabAfter ? [r.personsTabBefore, ...r.personsTabAfter].join(" → ") : ""} |`);
process.exit(0);
