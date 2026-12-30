// Spike, on a CI Mac only: two Chromes of one account; which way hands the screen back to the person's one?
import { spawn, execFile } from "node:child_process";
import { mkdtempSync, realpathSync } from "node:fs";
import { join } from "node:path";
if (process.env.CI !== "true" || !process.env.CHROME) process.exit(1);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (c, a) => new Promise((r) => execFile(c, a, { timeout: 20000 }, (e, o, er) => r(String(o) + String(er))));
const T = realpathSync(mkdtempSync("/tmp/ba-hand-"));
const start = (name, extra) => {
  const c = spawn(process.env.CHROME, ["--remote-debugging-pipe", `--user-data-dir=${join(T, name)}`, "--no-first-run", "--no-default-browser-check", ...extra], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
  let id = 0, buf = "";
  const wait = new Map();
  c.stdio[4].on("data", (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf("\0")) >= 0) { const m = JSON.parse(buf.slice(0, i)); buf = buf.slice(i + 1); wait.get(m.id)?.(m); wait.delete(m.id); }
  });
  c.send = (method, params = {}) => new Promise((r) => { const n = ++id; wait.set(n, r); c.stdio[3].write(JSON.stringify({ id: n, method, params }) + "\0"); });
  return c;
};
const frontPid = async () => Number(((await run("lsappinfo", ["info", "-only", "pid", (await run("lsappinfo", ["front"])).trim()])).match(/pid"?\s*=\s*(\d+)/) || [])[1]);
const theirs = start("person", ["about:blank"]);
await theirs.send("Browser.getVersion");
await sleep(4000);
const ours = start("automation", ["--no-startup-window"]);
const tab = (await ours.send("Target.createTarget", { url: "about:blank", background: true })).result.targetId;
await sleep(3000);
const who = async () => { const p = await frontPid(); return p === theirs.pid ? "the person's Chrome" : p === ours.pid ? "the automation Chrome" : `pid ${p}`; };
console.log("[hand] before:", await who());
const jxa = `ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationWithProcessIdentifier(${theirs.pid}).activateWithOptions(2)`;
for (const [name, back] of [["open -a (by app)", () => run("open", ["-a", "/Applications/Google Chrome.app"])], ["by process id", () => run("osascript", ["-l", "JavaScript", "-e", jxa])]]) {
  await run("osascript", ["-l", "JavaScript", "-e", jxa]);
  await sleep(1500);
  const a = await who();
  await ours.send("Target.activateTarget", { targetId: tab });
  await sleep(1500);
  const b = await who();
  const out = (await back()).trim();
  await sleep(1500);
  console.log(`[hand] ${name}: ${a} -> woken: ${b} -> handed back: ${await who()}  (${out})`);
}
ours.kill();
theirs.kill();
process.exit(0);
