#!/usr/bin/env node
// EXPERIMENT: what makes a screenshot of a background tab wait, and what ends the wait? Real Chrome, throwaway
// profile, three tabs opened in the background like ours, nothing else going on. One variant per process.
import { spawn } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir, platform } from "node:os";
import { join } from "node:path";
if (process.env.CI !== "true") process.exit(1);
const V = process.argv[2], N = Number(process.argv[3] || 24), CAP = 8000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const exe = { linux: "google-chrome", darwin: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", win32: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe" }[platform()];
const P = 9555, prof = mkdtempSync(join(tmpdir(), "shot-"));
const chrome = spawn(exe, [`--remote-debugging-port=${P}`, `--user-data-dir=${prof}`, "--no-first-run", "--no-default-browser-check", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "about:blank"], { stdio: "ignore" });
const form = (c) => `<!doctype html><title>${c}</title><p>PAGE ${c}</p><input id=name oninput="echo.textContent=this.value"><button onclick="n.textContent=+n.textContent+1">Add</button><span id=n>0</span><span id=echo></span>`;
const srv = createServer((q, s) => { s.setHeader("content-type", "text/html"); s.end(form(q.url)); });
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}`;
const J = (p, o) => fetch(`http://127.0.0.1:${P}${p}`, o).then((r) => r.json());
let ver; for (let i = 0; i < 100 && !ver; i++) { ver = await J("/json/version").catch(() => null); if (!ver) await sleep(200); }
const open = (url) => new Promise((ok, no) => {
  const ws = new WebSocket(url), wait = new Map(); let id = 0;
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (wait.has(d.id)) { wait.get(d.id)(d); wait.delete(d.id); } };
  ws.onerror = no;
  ws.onopen = () => ok({ send: (method, params = {}) => new Promise((r) => { wait.set(++id, r); ws.send(JSON.stringify({ id, method, params })); }), close: () => ws.close() });
});
const b = await open(ver.webSocketDebuggerUrl), tabs = [];
for (const c of "ABC") tabs.push((await b.send("Target.createTarget", { url: `${SITE}/${c}`, background: true })).result.targetId);
await sleep(3000);
const cap = (p, ms) => Promise.race([p, sleep(ms).then(() => null)]);
const ms = [], vis = [];
for (let i = 0; i < N; i++) {
  const url = `ws://127.0.0.1:${P}/devtools/page/${tabs[i % 3]}`;
  // what an agent does just before: a new page every other time, and a click
  const pre = await open(url);
  if (i % 6 < 3) { await pre.send("Page.navigate", { url: `${SITE}/${"ABC"[i % 3]}${i}` }); await sleep(300); }
  await pre.send("Runtime.evaluate", { expression: "document.querySelector('button').click()" });
  vis.push((await pre.send("Runtime.evaluate", { expression: "document.visibilityState" })).result.result.value);
  pre.close();
  await sleep(2000);
  const s = await open(url), t = Date.now();
  if (V === "focus") await s.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  const shot = () => s.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  const first = shot();
  let r = null;
  if (V === "resend") { for (let k = 0; k < 7 && !r; k++) r = await cap(k ? Promise.race([first, shot()]) : first, 1000); }
  else if (V === "reattach") { r = await cap(first, 1000); for (let k = 0; k < 6 && !r; k++) { const q = await open(url); r = await cap(q.send("Page.captureScreenshot", { format: "png" }), 1000); q.close(); } }
  else if (V === "nudge") { r = await cap(first, 1000); if (!r) { await s.send("Emulation.setFocusEmulationEnabled", { enabled: true }); r = await cap(first, CAP - 1000); } }
  else r = await cap(first, CAP);
  ms.push(r?.result?.data ? Date.now() - t : -1);
  s.close();
}
const ok = ms.filter((x) => x >= 0).sort((a, b) => a - b);
console.log(`::notice title=${V} ${platform()}::${ver.Browser} · ${ms.length} shots · none in ${CAP / 1000}s: ${ms.length - ok.length} · over 1s: ${ok.filter((x) => x > 1000).length} · median ${ok[ok.length >> 1]} · max ${ok.at(-1)} · visibility ${[...new Set(vis)]} · all ${ms.join(" ")}`);
chrome.kill(); process.exit(0);
