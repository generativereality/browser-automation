#!/usr/bin/env node
// Tables from soak-*.json files:  node soak/report.mjs <files…>
import { readFileSync } from "node:fs";
const runs = process.argv.slice(2).map((f) => JSON.parse(readFileSync(f, "utf8")));
const med = (a) => (a.length ? a.sort((x, y) => x - y)[a.length >> 1] : null);
const os = (r) => ({ darwin: "macOS", linux: "Linux", win32: "Windows" })[r.platform];
const count = (a, f) => a.filter(f).length;
const line = (c) => `| ${c.join(" | ")} |`;
const key = (r) => `${r.tool}|${os(r)}`;
const quiet = runs.filter((r) => r.mode === "quiet"), broken = runs.filter((r) => r.mode === "breaks");
if (quiet.length) {
  console.log("### Nothing broken on purpose\n\n| Tool | System | Runs | Hours | Commands | Hangs | Errors | of those: retry helped | page opened again | tool restarted | killed by hand | Lost page | Lost login | Server or daemon exits | Browser exits |");
  console.log("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
  for (const k of [...new Set(quiet.map(key))]) {
    const g = quiet.filter((r) => key(r) === k), e = g.flatMap((r) => r.events), c = g.flatMap((r) => r.commands), f = e.filter((x) => x.kind === "failure");
    console.log(line([...k.split("|"), g.length, (g.reduce((a, r) => a + r.seconds, 0) / 3600).toFixed(1), c.length, count(c, (x) => x.bad === "hang"), count(f, (x) => x.what === "error"),
      ...["retry", "reopen", "restart", "kill"].map((h) => count(f, (x) => x.how === h)), count(f, (x) => x.what === "lost-page"), count(f, (x) => x.what === "lost-login"),
      count(e, (x) => /server-exit|daemon-exit/.test(x.kind)), count(e, (x) => x.kind === "browser-exit")]));
  }
  console.log("\n### Slower or bigger over time (first and last half hour of work)\n\n| Tool | System | Run | ms per command, first → last | slowest command | tool memory, MB | browser memory, MB |\n|---|---|---|---|---|---|---|");
  for (const r of quiet) {
    const ok = r.commands.filter((c) => !c.bad && ["text", "snap", "click", "fill"].includes(c.op)), first = ok.filter((c) => c.at < 1800), last = ok.filter((c) => c.at > r.seconds - 1800);
    const s = r.samples.filter((x) => x.phase === "busy"), q = Math.max(1, Math.min(20, s.length >> 2)), m = (a, k) => med(a.map((x) => x[k])), max = r.commands.reduce((a, c) => (c.ms > a.ms ? c : a), { ms: 0 });
    console.log(line([r.tool, os(r), r.started.slice(0, 16), `${med(first.map((c) => c.ms))} → ${med(last.map((c) => c.ms))}`, `${max.ms} ms (${max.op})`, `${m(s.slice(0, q), "toolMB")} → ${m(s.slice(-q), "toolMB")}`, `${m(s.slice(0, q), "browserMB")} → ${m(s.slice(-q), "browserMB")}`]));
  }
}
if (broken.length) {
  console.log("\n### Broken on purpose\n\nWhat got each session working again, over every repeat and session.\n\n| What was done | Tool | System | Times × sessions | Next read | Working again by | Median time back | Signed in after |\n|---|---|---|---|---|---|---|---|");
  const tally = (a) => Object.entries(a.reduce((o, x) => ((o[x] = (o[x] || 0) + 1), o), {})).sort((x, y) => y[1] - x[1]).map(([k, v]) => `${k} ${v}`).join(", ");
  for (const name of [...new Set(broken.flatMap((r) => r.breaks.map((b) => b.name)))])
    for (const k of [...new Set(broken.map(key))]) {
      const b = broken.filter((r) => key(r) === k).flatMap((r) => r.breaks).filter((x) => x.name === name);
      const victims = b.flatMap((x) => Object.entries(x.sessions).filter(([n]) => !x.did?.victim || x.did.victim === n).map(([, v]) => v)), others = b.flatMap((x) => Object.entries(x.sessions).filter(([n]) => x.did?.victim && x.did.victim !== n).map(([, v]) => v));
      for (const [who, v] of [["", victims], [" (the other two sessions)", others]]) if (v.length)
        console.log(line([name + who, ...k.split("|"), v.length, tally(v.map((x) => x.read || "–")), tally(v.map((x) => x.how)), `${(med(v.map((x) => x.backMs)) / 1000).toFixed(1)} s`, tally(v.map((x) => (x.login === undefined || x.login === null ? "?" : x.login ? "yes" : "no")))]));
    }
  console.log("\n### Under heavy load\n\n| Tool | System | Load | Commands | Hangs | Errors | What helped | Median ms per command |\n|---|---|---|---|---|---|---|---|");
  for (const k of [...new Set(broken.map(key))]) {
    const g = broken.filter((r) => key(r) === k), c = g.flatMap((r) => r.commands).filter((x) => x.phase === "load"), f = g.flatMap((r) => r.events).filter((x) => x.kind === "failure" && x.phase === "load");
    console.log(line([...k.split("|"), g.flatMap((r) => r.breaks).filter((b) => b.load).map((b) => b.load).join(", "), c.length, count(c, (x) => x.bad === "hang"), count(c, (x) => x.bad === "error"), tally(f.map((x) => x.how)) || "–", med(c.filter((x) => !x.bad).map((x) => x.ms))]));
  }
}
