import { define } from 'gunshi'
import { consola } from 'consola'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { STARTS_WITHOUT_WINDOW } from '../core/broker.js'
import { launchScriptPath } from '../core/paths.js'
import { cdpPort, closeBrowser, listPageTargets, socketPath, usesPipe } from '../core/cdp.js'
import { activeContextName } from '../core/context-store.js'
import { personalizeIfNeeded } from '../core/context-launch.js'
import { probeRenderer, explainRendererFailure, chromeLogPath } from '../core/renderer-health.js'
import { askRenderer } from '../core/renderer-wake.js'
import { legacyProfileDir, migrateProfile, resolveProfile } from '../core/profile.js'
import { LISTING_HANGS } from '../core/process-list.js'
import { chromeExecutable, chromeSearchDescription, edgeHint } from '../core/chrome-path.js'
import { cdpUp, startChrome, stopOurChrome, stopPortChrome } from '../core/launch-windows.js'
import { describeUnanswered, pipeHealth, portChromeProfile, portChromeRunning, quitPortChrome, startBroker, stopBroker } from '../core/launch-pipe.js'

/** Set when this `launch` started Chrome itself (not "already running"). */
let justStarted = false

export const launchCommand = define({
  name: 'launch',
  description: 'Start (idempotent) this user\'s headed Chrome with the persistent profile, and verify it can still make renderers',
  args: {
    status: { type: 'boolean', description: 'Only report whether the CDP browser is up (exit 0/1) — reachability, not health' },
    restart: { type: 'boolean', description: 'Quit this user\'s running Chrome first, then launch. CLOSES ALL ITS TABS — the only recovery for a browser that can no longer launch renderers (see `doctor`).' },
  },
  async run(ctx) {
    // **The pipe, everywhere** (core/launch-pipe.ts): every platform and every
    // login context. The port only when BROWSER_AUTOMATION_CDP asks for it —
    // and then **Windows has its own path** (core/launch-windows.ts): the launch
    // script is POSIX (open, pgrep, pkill, nohup) and under Git Bash it refused
    // with "unsupported OS MINGW64_NT", so agents started Chrome by hand.
    if (usesPipe()) {
      const ok = await launchPipe(ctx.values.status === true, ctx.values.restart === true)
      if (!ok) process.exit(1)
      if (ctx.values.status) return
    } else if (process.platform === 'win32') {
      const ok = await launchWindows(ctx.values.status === true, ctx.values.restart === true)
      if (!ok) process.exit(1)
      if (ctx.values.status) return
    } else {
    const script = launchScriptPath()
    if (!existsSync(script)) {
      consola.error(`launch-chrome.sh not found at ${script}. Reinstall the package.`)
      process.exit(1)
    }
    // **The port is passed, never assumed.** `cdpPort()` is the one place it is
    // decided; the script has a fallback of its own only so a person can run it
    // by hand, and the two must not be allowed to drift.
    // `--restart` is destructive to every session sharing this browser, so it
    // is never implied — not by a failed launch, not by an unhealthy doctor.
    // Something has to type it.
    const port = ['--port', String(cdpPort())]
    // The script names the context in its hint; it decides nothing from it.
    const env = { ...process.env, BA_CONTEXT_FLAG: activeContextName() ?? '' }
    const bash = (extra: string[]) => spawnSync('bash', [script, ...port, ...extra], { stdio: 'inherit', env })

    // `--status` asks only about the port; it neither moves nor opens anything.
    if (ctx.values.status) process.exit(bash(['--status']).status ?? 1)

    // **Quit before moving.** A profile is never moved underneath a running
    // Chrome, so a restart stops it first, then migrates, then launches — which
    // makes `launch --restart` the way to move a profile that is in use now.
    if (ctx.values.restart) {
      // Quit cleanly over CDP first; `--stop` then waits for the process and
      // only signals it if it is still there. A Chrome that is not answering
      // (the usual reason to restart) just falls through to the signals.
      // Count first: once it is asked to quit there is nothing left to count,
      // and "how many tabs am I closing" is the one thing to say before doing it.
      const tabs = await listPageTargets().then((t) => t.length).catch(() => null)
      if (tabs !== null) consola.info(`Restarting Chrome on :${cdpPort()} — closing ${tabs} open tab(s).`)
      await closeBrowser().catch(() => {})
      const stop = bash(['--stop', '--profile', resolveProfile().dir])
      if (stop.status !== 0) process.exit(stop.status ?? 1)
    }

    // **Move the profile out of Chrome's own folder, if it is still there.**
    // See core/profile.ts: inside Google Chrome's app-data container, an
    // app-hosted session is refused by macOS and Chrome dies on its own
    // SingletonLock. Every outcome hands back a profile that holds the logins;
    // a refused move keeps the old folder working rather than starting fresh.
    const m = await migrateProfile()
    if (m.outcome === 'moved') consola.success(`Profile ${m.detail} — logins travel with it.`)
    else if (m.outcome === 'refused' || m.outcome === 'failed') consola.warn(`Profile not moved: ${m.detail}`)
    else if (m.outcome === 'in-use') consola.info(`Profile not moved yet: ${m.detail}`)
    if (!ctx.values.status) await personalizeIfNeeded()

    // The binary is decided here too (core/chrome-path.ts) and passed down, so
    // the script never has its own idea of where Chrome lives. When none is
    // found the script still runs: an already-running Chrome needs no binary,
    // and if one is needed the script says where it looked.
    const chrome = chromeExecutable()
    if (chrome.ignored) consola.warn(`Ignoring ${chrome.ignored}.`)
    const r = bash(['--profile', m.dir, ...(chrome.path ? ['--chrome', chrome.path] : [])])

    if (r.status !== 0) process.exit(r.status ?? 1)
    }

    // **"Already running" is not a health check, so do the health check.**
    //
    // Everything the script can see is a property of the browser PROCESS: the
    // port is held, `/json/version` answers, targets list. None of that
    // survives contact with the failure this browser actually has — losing the
    // ability to give a new tab a renderer (see core/renderer-health.ts). A
    // Chrome in that state answers every cheap probe and fails every `goto`.
    //
    // Measured 2026-09-07: a Chrome up 12 days had `launch` reporting
    // "nothing to do", a normal `/json/version`, and 10 targets listed, while
    // `goto` exited 1 and `eval` timed out at 30000ms. The operator spent many
    // minutes raising timeouts, because the one line that would have said
    // otherwise was a hint printed unconditionally on every launch — which
    // reads as boilerplate precisely because it is. A measured verdict that
    // only appears when it is true is worth more than any wording.
    //
    // The probe costs one throwaway tab and ~100ms, on every launch, and it is
    // the only thing here that talks to a renderer at all.
    // A Chrome this command just started cannot have lost the ability to make
    // renderers (that takes a long-lived process), so the startup tab answering
    // is proof enough and saves creating and closing a probe tab. Anything short
    // of a clean answer falls back to the full probe below.
    // Chrome answers on the pipe a moment before it has opened that tab
    // (measured ~50ms), so wait briefly for it, but not long: a Chrome started
    // with `--no-startup-window` (an app's wrapper) never opens one, and then
    // the full probe is the quicker way. On macOS and Windows that is every
    // Chrome this starts (STARTUP_ARG in core/broker.ts), so there is no wait.
    if (justStarted && !STARTS_WITHOUT_WINDOW) {
      const t0 = Date.now()
      let first: { id: string } | undefined
      while (!first && Date.now() - t0 <= 500) {
        first = await listPageTargets().then((t) => t[0]).catch(() => undefined)
        if (!first) await new Promise((r) => setTimeout(r, 25))
      }
      const a = first ? await askRenderer(first.id, 2000).catch(() => null) : null
      if (a?.outcome === 'ok') {
        consola.success(`Renderer check: the startup tab answered in ${Date.now() - t0}ms — this Chrome works.`)
        return
      }
    }
    const health = await probeRenderer().catch((e: any) => ({
      ok: false as const, ms: 0, pageTargets: 0, reason: String(e?.message ?? e),
      outcome: 'error' as const, verdict: 'unknown' as const, attempts: [],
    }))
    if (health.ok) {
      const woke = health.attempts.some((a) => a.woke)
      consola.success(
        `Renderer capacity: a new tab got a live renderer in ${health.ms}ms — this Chrome works.`
        + (woke ? ' (It had to be activated to get there — this browser is slow to give background tabs a renderer.)' : ''),
      )
      return
    }
    // A browser that cannot make renderers is not a successful launch, whatever
    // the script concluded from the port being held. Fail, so a script that
    // chains off `launch` stops here instead of on a mystery `goto` timeout.
    //
    // But say which failure it is. "Unusable" was printed for a browser that
    // was merely slow, directly above advice to restart it — see the header of
    // core/renderer-health.ts for what that cost.
    consola.error(
      health.verdict === 'wedged'
        ? 'Chrome is up, but it can never make a renderer again — this browser is unusable.\n'
        : 'Chrome is up, but a new tab did not get a working renderer in time.\n',
    )
    for (const line of (await explainRendererFailure(health)).split('\n')) consola.log(line)
    consola.log(`\nChrome's own log: ${chromeLogPath()}`)
    process.exit(1)
  },
})

/**
 * Windows: the launch script's contract in TypeScript. Prints the same lines
 * the script prints, so an agent reading either learns the same thing.
 * Returns false on a failure that must stop `launch` before the health check.
 */
async function launchWindows(statusOnly: boolean, restart: boolean): Promise<boolean> {
  const port = cdpPort()
  if (statusOnly) {
    const up = await cdpUp(port)
    consola.log(up ? `Chrome CDP on :${port} is up` : `Chrome CDP on :${port} is NOT running`)
    return up
  }
  if (restart) {
    const tabs = await listPageTargets().then((t) => t.length).catch(() => null)
    if (tabs !== null) consola.info(`Restarting Chrome on :${port} — closing ${tabs} open tab(s).`)
    try {
      const r = await stopOurChrome(port, (s) => consola.warn(s))
      if (r === 'not-ours') {
        consola.error(`Refusing to restart a Chrome this account did not start (something else serves :${port}).`)
        return false
      }
    } catch (e: any) {
      consola.error(String(e?.message ?? e))
      return false
    }
  }
  const m = await migrateProfile()
  if (m.outcome === 'moved') consola.success(`Profile ${m.detail} — logins travel with it.`)
  else if (m.outcome === 'refused' || m.outcome === 'failed') consola.warn(`Profile not moved: ${m.detail}`)
  await personalizeIfNeeded()

  const r = await startChrome(port, m.dir, chromeLogPath())
  switch (r.outcome) {
    case 'already-running':
      consola.log(`Already running on :${port} — the port is held.`)
      consola.log(`Drive it with: browser-automation goto -s <session>${activeContextName() ? ` --context ${activeContextName()} <url>  (a session opened in it follows it; later commands need no --context)` : ' <url>'}`)
      consola.log('(Port held is not health. Check it works: browser-automation doctor)')
      return true
    case 'launched':
      consola.log(`Chrome launched on :${port} in ${r.seconds}s (profile: ${m.dir}, log: ${chromeLogPath()})`)
      consola.log(`Drive it with: browser-automation goto -s <session>${activeContextName() ? ` --context ${activeContextName()} <url>  (a session opened in it follows it; later commands need no --context)` : ' <url>'}`)
      return true
    case 'not-ours':
      consola.error(
        `Something on this computer is already serving CDP on port ${port}, and it is not a Chrome `
        + `this account started. Driving it would act in ANOTHER user's browser — quit Chrome in that `
        + `account, or set BROWSER_AUTOMATION_PORT to a free port for this one.`,
      )
      return false
    case 'no-chrome':
      consola.error(
        `No Chrome was found (looked in ${chromeSearchDescription()}). `
        + 'Install Chrome — winget install --id Google.Chrome -e — or set BROWSER_AUTOMATION_CHROME to chrome.exe, '
        + 'or BROWSER_AUTOMATION_EDGE=1 to use Edge.',
      )
      return false
    case 'timeout':
      consola.error(`Chrome did not serve CDP on :${port} within 60s. Chrome's log: ${r.log}`)
      return false
  }
}

/** Two profile paths are the same folder (Windows paths ignore case and slash direction). */
function sameDir(a: string, b: string): boolean {
  if (process.platform !== 'win32') return a === b
  const n = (p: string) => resolve(p).toLowerCase()
  return n(a) === n(b)
}

/**
 * Chrome on the DevTools pipe, behind the broker: every platform, and every
 * login context (its own broker). Returns false on a failure that must stop
 * `launch` before the health check.
 */
async function launchPipe(statusOnly: boolean, restart: boolean): Promise<boolean> {
  const sock = () => socketPath()
  const ctxName = activeContextName()
  const driveIt = `Drive it with: browser-automation goto -s <session>${ctxName ? ` --context ${ctxName} <url>  (a session opened in it follows it; later commands need no --context)` : ' <url>'}`
  if (statusOnly) {
    // Reports, never acts: a hung broker is named, and left for `launch`.
    const h = await pipeHealth()
    if (h.state === 'up') consola.log(`Chrome is up on the pipe (${sock()})`)
    else if (h.state === 'down') consola.log(`Chrome is NOT running (nothing answers on ${sock()})`)
    else consola.log(describeUnanswered(h))
    return h.state === 'up'
  }

  // **A browser of this account still on the open port**, from before the move.
  // Whatever it holds, it is the exposure the move exists to close, so it is
  // always named. But it is only THIS browser's business when it has the
  // profile this launch is about to open: that one stops the pipe Chrome
  // starting, and `--restart` quits it to switch it over. One on any other
  // profile is somebody else's browser (another launcher's, a test's) and is
  // never touched — `--restart` quitting it closed a person's tabs once.
  const onPort = await portChromeRunning()
  if (onPort === null) consola.warn(`Not checked for a browser from before the pipe: ${LISTING_HANGS}.`)
  if (onPort) {
    const theirs = await portChromeProfile()
    const mine = resolveProfile().dir
    const where = `port ${cdpPort()}${theirs ? ` (profile ${theirs})` : ''}`
    if (!theirs || !sameDir(theirs, mine)) {
      consola.warn(`This account also has a browser listening on ${where}; anything on this computer can drive it. It is not this one, so it is left alone.`)
    } else if (!restart) {
      consola.error(
        `This browser is still running on ${where}, from before the move to the pipe, and anything on this `
        + `computer can drive it. Switch it over:\n  browser-automation launch --restart\n`
        + `That quits it (closing its tabs; logins are kept) and starts it again on the pipe.`,
      )
      return false
    } else {
      consola.info(`Quitting this browser on ${where} to start it again on the pipe.`)
      if (process.platform === 'win32') {
        try {
          await stopPortChrome(cdpPort(), quitPortChrome, (s) => consola.warn(s))
        } catch (e: any) {
          consola.error(String(e?.message ?? e))
          return false
        }
      } else {
        await quitPortChrome().catch(() => {})
        // The script's quit-and-wait: waits for the profile's lock to go before
        // it escalates to signals.
        const r = spawnSync('bash', [launchScriptPath(), '--port', String(cdpPort()), '--stop', '--profile', theirs], { stdio: 'inherit' })
        if (r.status !== 0) return false
      }
    }
  }

  let h = await pipeHealth()
  // Another launch's broker, still in its cold start: wait it out, as that
  // launch does, rather than start a second Chrome on the same profile.
  for (let i = 0; h.state === 'starting' && i < 60; i++) {
    await new Promise((r) => setTimeout(r, 1000))
    h = await pipeHealth([2000])
  }
  if (h.state === 'up') {
    if (!restart) {
      consola.log(`Already running on the pipe (${sock()}).`)
      consola.log(driveIt)
      return true
    }
    const tabs = await listPageTargets().then((t) => t.length).catch(() => null)
    consola.info(`Restarting Chrome — closing ${tabs ?? '?'} open tab(s).`)
    try {
      await stopBroker((s) => consola.warn(s))
    } catch (e: any) {
      consola.error(String(e?.message ?? e))
      return false
    }
  } else if (h.state !== 'down') {
    // Hung, or a "starting" broker that never answered in a whole cold start.
    // Its tabs cannot be reached, so replacing it loses nothing reachable;
    // logins written before the hang are on disk.
    consola.warn(`${describeUnanswered({ ...h, state: 'hung' }, { hint: false })} Replacing it.`)
    try {
      await stopBroker((s) => consola.warn(s), { hung: true })
    } catch (e: any) {
      consola.error(String(e?.message ?? e))
      return false
    }
  }

  const m = await migrateProfile()
  if (m.outcome === 'moved') consola.success(`Profile ${m.detail} — logins travel with it.`)
  else if (m.outcome === 'refused' || m.outcome === 'failed') consola.warn(`Profile not moved: ${m.detail}`)
  await personalizeIfNeeded()
  if (process.platform === 'darwin' && m.dir === legacyProfileDir()) {
    // Exec'd directly, as the pipe needs, Chrome is refused its own folder by
    // macOS, and dies on a misleading SingletonLock error.
    consola.error(
      `The profile is still inside Chrome's own folder (${m.dir}), where macOS refuses a Chrome `
      + `started with the DevTools pipe.${m.detail ? ` ${m.detail}` : ''}`,
    )
    return false
  }

  const chrome = chromeExecutable()
  if (chrome.ignored) consola.warn(`Ignoring ${chrome.ignored}.`)
  if (!chrome.path) {
    consola.error(`No Chrome was found (looked for ${chromeSearchDescription()}). Install Chrome, or set BROWSER_AUTOMATION_CHROME to a Chromium browser's binary.${edgeHint(chrome)}`)
    return false
  }
  const r = await startBroker(chrome.path, m.dir, chromeLogPath())
  if (!r.ok) {
    consola.error(r.reason)
    return false
  }
  justStarted = true
  consola.log(`Chrome launched on the pipe in ${r.seconds}s (profile: ${m.dir}, ${process.platform === 'win32' ? 'pipe' : 'socket'}: ${sock()}, log: ${chromeLogPath()})`)
  consola.log(`No debugging port is open: only this account can reach it, through the ${process.platform === 'win32' ? 'named pipe' : 'socket'}.`)
  consola.log(driveIt)
  return true
}
