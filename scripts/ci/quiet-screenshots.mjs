#!/usr/bin/env node
// Does `screenshot` come back at once when the tab is in the background and nothing else is going on?
//
//   node scripts/ci/quiet-screenshots.mjs --exe <browser-automation binary> [--shots 12] [--report-only]
//
// Real Chrome, for a clean machine (a CI runner) with a desktop. Three sessions, one picture at a time, two quiet
// seconds before each. Up to 0.11.0 Chrome often drew no frame for such a tab, and the command waited up to 30 s.
import { execFile } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir, platform } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it starts Chrome."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const EXE = resolve(arg("--exe")), SHOTS = Number(arg("--shots", 12)), REPORT = process.argv.includes("--report-only"), LIMIT = 5000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const home = realpathSync(mkdtempSync(join(platform() === "darwin" ? "/tmp" : tmpdir(), "ba-shots-")));
const env = { ...process.env, BROWSER_AUTOMATION_HOME: home, BROWSER_AUTOMATION_PROFILE: join(home, "profile") };
for (const k of ["CHROME", "BROWSER_AUTOMATION_CHROME", "BAC_CONTEXT", "BAC_SESSION", "BROWSER_AUTOMATION_CDP"]) delete env[k];
const ba = (...a) => new Promise((r) => execFile(EXE, a, { env, timeout: 60000 }, (e, out, err) => r({ code: e ? (e.code ?? 1) : 0, out: out + err })));
const srv = createServer((q, s) => { s.setHeader("content-type", "text/html"); s.end(`<title>t</title><p>page ${q.url}</p><button onclick="n.textContent=+n.textContent+1">Add</button><span id=n>0</span>`); });
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}/`;

const must = (what, r) => { if (r.code) { console.error(`${what} failed:\n${r.out}`); process.exitCode = 1; } return r.code === 0; };
const ms = [], file = join(home, "shot.png");
if (must("launch", await ba("launch"))) {
  for (const s of "abc") must(`goto ${s}`, await ba("goto", "-s", s, SITE + s));
  for (let i = 0; i < SHOTS; i++) {
    const s = "abc"[i % 3];
    if (i % 6 < 3) must(`goto ${s}`, await ba("goto", "-s", s, `${SITE}${s}${i}`));
    await sleep(2000);
    rmSync(file, { force: true });
    const t = Date.now(), r = await ba("screenshot", "-s", s, "-o", file);
    ms.push(r.code === 0 && existsSync(file) ? Date.now() - t : -1);
  }
}
const slow = ms.filter((x) => x < 0 || x > LIMIT).length;
console.log(`::notice title=quiet screenshots ${platform()}${REPORT ? " (older release)" : ""}::${ms.length} taken, ${slow} failed or over ${LIMIT / 1000} s · ms: ${ms.join(" ")}`);
if (!REPORT && (slow || ms.length < SHOTS)) process.exitCode = 1;
if (REPORT) process.exitCode = 0;
try { process.kill(JSON.parse(readFileSync(join(home, "broker.json"), "utf8")).brokerPid, "SIGTERM"); } catch {}
process.exit();
