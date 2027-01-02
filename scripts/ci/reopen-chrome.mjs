#!/usr/bin/env node
// Does `goto` start Chrome again after it is gone, once, however many sessions ask at the same moment?
//
//   node scripts/ci/reopen-chrome.mjs --exe <browser-automation binary> [--rounds 5]
//
// Real Chrome. Each round kills it (Chrome, or its broker) and lets three sessions open a page at once.
// For a clean machine (a CI runner) with a desktop. The repo's suite has the same test with a fake Chrome,
// which does not run on Windows yet.
import { execFile } from "node:child_process";
import { mkdtempSync, readFileSync, realpathSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir, platform } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it starts and kills Chrome."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const EXE = resolve(arg("--exe")), ROUNDS = Number(arg("--rounds", 5));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const home = realpathSync(mkdtempSync(join(platform() === "darwin" ? "/tmp" : tmpdir(), "ba-reopen-")));
const env = { ...process.env, BROWSER_AUTOMATION_HOME: home, BROWSER_AUTOMATION_PROFILE: join(home, "profile") };
for (const k of ["CHROME", "BROWSER_AUTOMATION_CHROME", "BAC_CONTEXT", "BAC_SESSION", "BROWSER_AUTOMATION_CDP"]) delete env[k];
const ba = (...a) => new Promise((r) => execFile(EXE, a, { env, timeout: 90000 }, (e, out, err) => r({ code: e ? (e.code ?? 1) : 0, out: out + err })));
const state = () => JSON.parse(readFileSync(join(home, "broker.json"), "utf8"));
const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

const srv = createServer((q, s) => { s.setHeader("content-type", "text/html"); s.end(`<title>t</title><p>page ${q.url}`); });
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}/`;

let bad = 0;
const say = (ok, what, out = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${what}${ok ? "" : "\n" + out}`); if (!ok) bad++; };
const three = async (what) => {
  const t = Date.now();
  const r = await Promise.all(["a", "b", "c"].map((s) => ba("goto", "-s", s, `${SITE}${s}`)));
  r.forEach((x, i) => say(x.code === 0, `${what}: goto ${"abc"[i]} (${Date.now() - t} ms)`, x.out));
  for (const s of ["a", "b", "c"]) { const x = await ba("read", "-s", s); say(x.out.includes(`page /${s}`), `${what}: ${s} has its page`, x.out); }
};
await three("never started");
for (let i = 1; i <= ROUNDS; i++) {
  const st = state(), who = i % 2 ? "chromePid" : "brokerPid";
  process.kill(st[who], "SIGKILL");
  for (let n = 0; n < 100 && (alive(st.brokerPid) || alive(st.chromePid)); n++) await sleep(100);
  say(!alive(st.brokerPid) && !alive(st.chromePid), `round ${i}: ${who} killed, both gone`);
  await three(`round ${i}`);
}
try { process.kill(state().brokerPid, "SIGTERM"); } catch {}
console.log(bad ? `${bad} failed` : "all well");
process.exit(bad ? 1 : 0);
