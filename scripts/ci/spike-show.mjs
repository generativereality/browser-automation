// Spike for #26, on a CI machine only: can an extension the pipe loads select a tab without raising Chrome?
import { spawn, execFile } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, realpathSync } from "node:fs";
import { tmpdir, platform } from "node:os";
import { join } from "node:path";
if (process.env.CI !== "true" || !process.env.CHROME) process.exit(1);
const MAC = platform() === "darwin", FLAG = process.argv[2] === "flag";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (c, a) => new Promise((r) => execFile(c, a, { timeout: 20000 }, (e, o) => r(String(o))));
const T = realpathSync(mkdtempSync(join(MAC ? "/tmp" : tmpdir(), "ba-show-")));
mkdirSync(join(T, "ext"));
writeFileSync(join(T, "ext/manifest.json"), JSON.stringify({ manifest_version: 3, name: "browser-automation helper", version: "1.0", permissions: ["debugger"], background: { service_worker: "sw.js" } }));
writeFileSync(join(T, "ext/sw.js"), "self.show=async(id)=>{const t=(await chrome.debugger.getTargets()).find(x=>x.id===id);if(!t||!t.tabId)return 'no tab';await chrome.tabs.update(t.tabId,{active:true});return 'ok'}");

const front = [];
let on = true, sampler;
if (MAC) (async () => {
  while (on) {
    const a = (await run("lsappinfo", ["front"])).trim();
    front.push([Date.now(), ((await run("lsappinfo", ["info", "-only", "name", a])).match(/"([^"]*)"\s*$/) || [])[1]]);
    await sleep(15);
  }
})();
else {
  const ps = `Add-Type -Namespace B -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint p);'
while ($true) { $p=[uint32]0; [void][B.U]::GetWindowThreadProcessId([B.U]::GetForegroundWindow(),[ref]$p); $n = if ($p) { (Get-Process -Id $p).ProcessName } else { 'none' }; [Console]::Out.WriteLine($n); Start-Sleep -Milliseconds 15 }`;
  sampler = spawn("powershell.exe", ["-NoProfile", "-EncodedCommand", Buffer.from(ps, "utf16le").toString("base64")], { stdio: ["ignore", "pipe", "ignore"] });
  sampler.stdout.on("data", (d) => { for (const l of String(d).split(/\r?\n/)) if (l.trim()) front.push([Date.now(), l.trim()]); });
}

const c = spawn(process.env.CHROME, ["--remote-debugging-pipe", ...(FLAG ? ["--enable-unsafe-extension-debugging"] : []), `--user-data-dir=${join(T, "p")}`, "--no-first-run", "--no-default-browser-check", "about:blank"], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
let id = 0, buf = "";
const wait = new Map();
c.stdio[4].on("data", (d) => {
  buf += d;
  let i;
  while ((i = buf.indexOf("\0")) >= 0) {
    const m = JSON.parse(buf.slice(0, i));
    buf = buf.slice(i + 1);
    if (wait.has(m.id)) { wait.get(m.id)(m); wait.delete(m.id); }
  }
});
const send = (method, params = {}, sessionId) => new Promise((r) => {
  const n = ++id;
  wait.set(n, r);
  c.stdio[3].write(JSON.stringify({ id: n, method, params, sessionId }) + "\0");
  setTimeout(() => { if (wait.delete(n)) r({ error: "timeout " + method }); }, 10000);
});
const say = (...a) => console.log(`[${FLAG ? "with flag" : "no flag"}]`, ...a);

say((await send("Browser.getVersion")).result?.product);
const ext = await send("Extensions.loadUnpacked", { path: join(T, "ext") });
say("load:", JSON.stringify(ext.result || ext.error));
const page = async (n) => {
  const t = (await send("Target.createTarget", { url: "data:text/html,<title>" + n + "</title>", background: true })).result.targetId;
  return { t, s: (await send("Target.attachToTarget", { targetId: t, flatten: true })).result.sessionId };
};
const vis = async (p) => (await send("Runtime.evaluate", { expression: "document.visibilityState" }, p.s)).result?.result?.value;
const A = await page("A"), B = await page("B");
if (MAC) await run("open", ["-a", "TextEdit"]);
else spawn("notepad.exe", [], { detached: true, stdio: "ignore" }).unref();
await sleep(5000);
const step = async (name, f) => {
  const t0 = Date.now();
  const r = await f();
  await sleep(1500);
  say(name, "->", JSON.stringify(r), "| A", await vis(A), "| B", await vis(B), "| front:", [...new Set(front.filter(([t]) => t >= t0).map(([, n]) => n))].join(" -> "));
};
await step("before", async () => "");
if (ext.result) {
  let sw;
  for (let i = 0; i < 40 && !sw; i++) {
    sw = (await send("Target.getTargets", { filter: [{}] })).result.targetInfos.find((t) => t.type === "service_worker" && t.url.includes(ext.result.id));
    if (!sw) await sleep(250);
  }
  say("service worker:", sw?.url);
  if (sw) {
    const s = (await send("Target.attachToTarget", { targetId: sw.targetId, flatten: true })).result.sessionId;
    for (const [n, p] of [["A", A], ["B", B]]) {
      await step("extension shows " + n, async () => (await send("Runtime.evaluate", { expression: `self.show(${JSON.stringify(p.t)})`, awaitPromise: true, returnByValue: true }, s)).result?.result?.value);
    }
  }
}
await step("activateTarget A (control)", async () => (await send("Target.activateTarget", { targetId: A.t })).error ?? "ok");
on = false;
sampler?.kill();
c.kill();
process.exit(0);
