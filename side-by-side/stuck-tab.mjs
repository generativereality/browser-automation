#!/usr/bin/env node
// After a page that never answers: what frees the tab? Real Chrome, clean machine.  CI=true node stuck-tab.mjs <ba>
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { resolve } from "node:path";
if (process.env.CI !== "true") process.exit(1);
const BA = resolve(process.argv[2]);
const srv = createServer((q, s) => { if (q.url.startsWith("/never")) return; s.setHeader("content-type", "text/html"); s.end("<title>ok</title><p>fine " + q.url); });
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const U = `http://127.0.0.1:${srv.address().port}`;
const run = (a, ms = 45000) => new Promise((r) => {
  const t = Date.now(), p = spawn(BA, a, { stdio: ["ignore", "pipe", "pipe"] }); let o = "";
  const k = setTimeout(() => p.kill("SIGKILL"), ms);
  p.stdout.on("data", (d) => (o += d)); p.stderr.on("data", (d) => (o += d));
  p.on("exit", (c) => { clearTimeout(k); const x = { cmd: a.join(" ").replace(U, ""), exit: c, s: +((Date.now() - t) / 1000).toFixed(1), out: o.replace(/\s+/g, " ").slice(-160) }; lines.push(x); console.log(JSON.stringify(x)); r(x); });
});
const lines = [];
await run(["launch"], 90000);
const tries = { "nothing": null, "Page.stopLoading": ["Page.stopLoading"], "Page.navigate": ["Page.navigate", JSON.stringify({ url: U + "/two" })], "evaluate stop": ["Runtime.evaluate", '{"expression":"window.stop()"}'], "Page.enable": ["Page.enable"], "Target.getTargetInfo": ["Target.getTargetInfo"] };
await Promise.all(Object.entries(tries).map(async ([name, m], i) => {
  const s = "t" + i;
  await run(["goto", "-s", s, U + "/one" + i]);
  await run(["goto", "-s", s, U + "/never" + i]);
  if (m) await run(["cdp", "-s", s, ...m]);
  await run(["read", "-s", s]);
  await run(["goto", "-s", s, U + "/three" + i]);
  await run(["read", "-s", s]);
}));
console.log("::notice title=stuck tab::" + lines.map((l) => JSON.stringify(l)).join("%0A").slice(0, 12000));
process.exit(0);
