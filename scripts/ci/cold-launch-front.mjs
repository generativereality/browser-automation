#!/usr/bin/env node
// Does starting the automation Chrome take the screen from the app the person is using? (issue #25)
//
//   node scripts/ci/cold-launch-front.mjs --exe <browser-automation binary> [--expect quiet|loud] [--port]
//
// Puts another app in front, samples which app is in front all the time, and runs a cold `launch`, a first
// `goto`, closing that tab, and a second `goto`. `--expect loud` is the control: the last release before the
// fix must take the front, or the check proves nothing on this machine. `--port`: the old way, on a debugging
// port (BROWSER_AUTOMATION_CDP), instead of the pipe.
// For a clean machine (a CI runner) with a real desktop: macOS or Windows.
import { spawn, execFile, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, realpathSync } from "node:fs";
import { tmpdir, platform } from "node:os";
import { join, resolve } from "node:path";

if (process.env.CI !== "true") { console.error("Only for a clean machine: it puts apps in front of whatever you are doing."); process.exit(1); }
const arg = (n, d) => { const i = process.argv.indexOf(n); return i < 0 ? d : process.argv[i + 1]; };
const EXE = resolve(arg("--exe")), EXPECT = arg("--expect", "quiet"), PORT = process.argv.includes("--port"), LABEL = EXPECT + (PORT ? " port" : "");
const MAC = platform() === "darwin";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (c, a, o = {}) => new Promise((r) => execFile(c, a, { timeout: 90000, ...o }, (e, out, err) => r({ code: e ? (e.code ?? 1) : 0, out: String(out), err: String(err) })));

const home = realpathSync(mkdtempSync(join(MAC ? "/tmp" : tmpdir(), "ba-front-")));
// The real HOME and USERPROFILE stay: without HOME's keychain a page never loads on macOS, and Windows Chrome
// finds its app-data folder by USERPROFILE.
const env = { ...process.env, BROWSER_AUTOMATION_HOME: home, BROWSER_AUTOMATION_PROFILE: join(home, "profile") };
for (const k of ["CHROME", "BROWSER_AUTOMATION_CHROME", "BAC_CONTEXT", "BAC_SESSION", "BROWSER_AUTOMATION_CDP"]) delete env[k];
if (PORT) { env.BROWSER_AUTOMATION_CDP = "http://127.0.0.1:9351"; env.BROWSER_AUTOMATION_PORT = "9351"; }

// --- which app is in front, sampled all the time ---
const front = [];
let sampler, sampling = true;
if (MAC) {
  (async () => {
    while (sampling) {
      const asn = (await run("lsappinfo", ["front"])).out.trim();
      const name = ((await run("lsappinfo", ["info", "-only", "name", asn])).out.match(/"([^"]*)"\s*$/) || [])[1] || "?";
      front.push([Date.now(), name]);
      await sleep(20);
    }
  })();
} else {
  const ps = `
Add-Type -Namespace B -Name U -MemberDefinition @'
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint p);
'@
while ($true) {
  $p = [uint32]0; $h = [B.U]::GetForegroundWindow()
  if ($h -ne [IntPtr]::Zero) { [void][B.U]::GetWindowThreadProcessId($h, [ref]$p) }
  $n = if ($p) { try { (Get-Process -Id $p -ErrorAction Stop).ProcessName } catch { '?' } } else { 'none' }
  [Console]::Out.WriteLine($n); [Console]::Out.Flush()
  Start-Sleep -Milliseconds 20
}`;
  sampler = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(ps, "utf16le").toString("base64")], { stdio: ["ignore", "pipe", "ignore"] });
  sampler.stdout.setEncoding("utf8");
  sampler.stdout.on("data", (d) => { for (const l of d.split(/\r?\n/)) if (l.trim()) front.push([Date.now(), l.trim()]); });
}
const now = () => front.at(-1)?.[1];

const srv = createServer((q, s) => { s.setHeader("content-type", "text/html"); s.end("<title>t</title><p>hello"); });
await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const SITE = `http://127.0.0.1:${srv.address().port}/`;

// --- the person's app ---
if (MAC) await run("open", ["-a", "TextEdit"]);
else spawn("notepad.exe", [], { detached: true, stdio: "ignore" }).unref();
for (let i = 0; i < 160 && !(front.length > 5 && /TextEdit|notepad/i.test(now())); i++) await sleep(250);
await sleep(1000);
const OTHER = now();
console.log(`[${LABEL}] in front before: ${OTHER}`);
// GitHub's ARM Windows keeps a setup window in front that Notepad cannot replace: any app but Chrome will do.
if (!OTHER || /^(none|\?)$|chrome/i.test(OTHER)) { console.error("The person's app never came to the front: nothing can be measured here."); finish(2); }

const frontPid = async () => Number(((await run("lsappinfo", ["info", "-only", "pid", (await run("lsappinfo", ["front"])).out.trim()])).out.match(/pid"?\s*=\s*(\d+)/) || [])[1]);
const isChrome = (n) => /chrome/i.test(n);
let tookFront = false, failed = false;
async function step(name, args) {
  const t0 = Date.now();
  const r = await run(EXE, args, { env });
  await sleep(2000);
  const seen = [...new Set(front.filter(([t]) => t >= t0).map(([, n]) => n))];
  if (seen.some(isChrome)) tookFront = true;
  if (r.code !== 0) failed = true;
  console.log(`[${LABEL}] ${name.padEnd(24)} exit ${r.code}  ${Date.now() - t0 - 2000}ms  in front: ${seen.join(" -> ")}`);
  if (r.code !== 0) console.log((r.out + r.err).trim().split("\n").slice(-6).join("\n"));
}
await step("cold launch", ["launch"]);
await step("first goto", ["goto", "-s", "a", SITE]);
await step("close its tab", ["close", "-s", "a"]);
await step("still up?", ["launch", "--status"]);
await step("goto again", ["goto", "-s", "b", SITE]);

// The person works in their OWN Chrome, and a tab has to be woken, which raises ours: theirs must come back.
if (MAC && !PORT) {
  await run("open", ["-n", "-a", "Google Chrome", "--args", `--user-data-dir=${join(home, "person")}`, "--no-first-run", "--no-default-browser-check", "about:blank"]);
  for (let i = 0; i < 60 && !isChrome(now()); i++) await sleep(250);
  await sleep(2000);
  const theirs = await frontPid();
  await run(EXE, ["new", "-s", "c", SITE], { env: { ...env, BROWSER_AUTOMATION_RENDERER_GRACE: "1" } });
  await sleep(2000);
  const back = (await frontPid()) === theirs;
  console.log(`[${LABEL}] a tab woken over the person's own Chrome: ${back ? "theirs is in front again" : "ours STAYED in front"}`);
  if (EXPECT === "quiet" && !back) failed = true;
}
await run(EXE, ["cdp", "--browser", "Browser.close"], { env });

console.log(`[${LABEL}] Chrome ${tookFront ? "TOOK the front" : "stayed behind"}${failed ? ", and a step FAILED" : ""}`);
finish(EXPECT === "loud" ? (tookFront ? 0 : 1) : (tookFront || failed ? 1 : 0));

function finish(code) {
  sampling = false;
  sampler?.kill();
  if (MAC) spawnSync("pkill", ["-f", home]);
  process.exit(code);
}
