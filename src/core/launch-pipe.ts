// `launch`: start the pipe broker (core/broker.ts), which starts Chrome. Every
// platform, and every login context (each its own broker). Only an explicit
// BROWSER_AUTOMATION_CDP still means the port (core/launch-windows.ts on Windows,
// scripts/launch-chrome.sh elsewhere).
//
// ⛔ **Chrome is exec'd here, not opened through open(1)** — the one thing
// scripts/launch-chrome.sh exists to avoid. open(1) hands the app to
// LaunchServices, and an app started that way inherits no file descriptors, so it
// cannot have our pipe. What open(1) bought was getting past the macOS app-data
// guard on a profile inside Google Chrome's own folder; the profile now lives
// under ~ (core/profile.ts), which no app guards, so a direct exec starts. A
// profile still in Chrome's folder is refused here with the way out, rather than
// started on the port.

import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, openSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { brokerDir, brokerStatePath, browserVersion, cdpPort, closeBrowser, connect, socketPath } from './cdp.js'
import { socketAnswers, type BrokerState } from './broker.js'
import { ourChromeProcess } from './launch-windows.js'
import { activeContextName, guardedStartRefusal } from './context-store.js'
import { allowlistDir } from './allowlist.js'
import { selfCommand } from './paths.js'
import { listProcesses, processWith } from './process-list.js'

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export function brokerLogPath(): string {
  return join(brokerDir(), 'broker.log')
}

export function brokerState(): BrokerState | null {
  try {
    return JSON.parse(readFileSync(brokerStatePath(), 'utf8')) as BrokerState
  } catch {
    return null
  }
}

function alive(pid: number | undefined): boolean {
  if (!pid || pid < 1) return false
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

/** A browser answers on the socket: the broker is there AND Chrome replies. */
export async function pipeUp(timeout = 3000): Promise<boolean> {
  if (!(await socketAnswers(socketPath(), timeout))) return false
  return browserVersion(timeout).then(() => true, () => false)
}

/**
 * What answers on the socket, told apart the way a caller has to act on it:
 *
 * - `up`: Chrome replies through the broker.
 * - `down`: nothing accepts on the socket.
 * - `starting`: the broker accepts but Chrome has not replied yet, and the
 *   broker is younger than a cold start (60s, as `startBroker` waits). It
 *   listens before Chrome is ready, so a second `launch` racing the first
 *   sees exactly this, and must not kill it.
 * - `hung`: the broker accepts, and Chrome has not replied on two tries,
 *   from a broker older than a cold start. Found on mbp21's rig account on
 *   2026-11-16: a 0.7.1 broker up since 11-06 accepted every connection and
 *   answered none, `launch` refused to replace a broker "already serving",
 *   and the brand app's first-run check failed until both pids were killed
 *   by hand. Its two renderers had been at 100% CPU for days.
 *
 * Two tries, because one timeout is not a verdict (renderer-health learned
 * that first): a Chrome busy for a few seconds is not hung.
 */
export type PipeHealth =
  | { state: 'up'; product: string }
  | { state: 'down' }
  | { state: 'starting' | 'hung'; brokerPid?: number; chromePid?: number; startedAt?: string; waited: number }

export const COLD_START_MS = 60_000

export async function pipeHealth(tries: number[] = [3000, 4000]): Promise<PipeHealth> {
  if (!(await socketAnswers(socketPath(), 3000))) return { state: 'down' }
  for (const t of tries) {
    try {
      return { state: 'up', product: (await browserVersion(t)).product }
    } catch { /* tried again below, then judged */ }
  }
  const st = brokerState()
  const started = st ? Date.parse(st.startedAt) : Number.NaN
  const young = Number.isFinite(started) && Date.now() - started < COLD_START_MS
  return {
    state: young ? 'starting' : 'hung',
    brokerPid: st?.brokerPid,
    chromePid: st?.chromePid,
    startedAt: st?.startedAt,
    waited: Math.round(tries.reduce((a, b) => a + b, 0) / 1000),
  }
}

/** One line on a broker that accepts and does not answer, for `launch --status` and `doctor`. */
export function describeUnanswered(h: Extract<PipeHealth, { state: 'starting' | 'hung' }>, { hint = true } = {}): string {
  const pids = `broker pid ${h.brokerPid ?? '?'}, Chrome pid ${h.chromePid ?? '?'}`
  if (h.state === 'starting') return `Chrome is starting: the broker (${pids}) accepts on ${socketPath()}, and Chrome has not answered yet.`
  return `The broker is hung: it accepts on ${socketPath()}, but Chrome has not answered in ${h.waited}s (${pids}, up since ${h.startedAt ?? '?'}).`
    + (hint ? ' `browser-automation launch` replaces it; its tabs close, and they cannot be reached as it is.' : '')
}

/**
 * Is this user's Chrome from before the move still running on the port?
 *
 * It holds the profile, so a pipe Chrome cannot open it alongside — and it is
 * the very exposure the move exists to close. `launch` says so and stops;
 * `launch --restart` quits it. null = cannot tell.
 */
export async function portChromeRunning(): Promise<boolean | null> {
  if (process.platform === 'win32') return ourChromeProcess(cdpPort()) !== null
  return processWith(`--remote-debugging-port=${cdpPort()}`)
}

/**
 * The --user-data-dir of this user's browser on the port, read off its command
 * line. The launch script's `--stop` waits for THAT profile's lock to go before
 * it escalates; given the wrong one it sees no lock, decides the profile is
 * released, and SIGKILLs a browser mid-flush.
 */
export async function portChromeProfile(): Promise<string | null> {
  if (process.platform === 'win32') return ourChromeProcess(cdpPort())?.profile ?? null
  const r = await listProcesses('ps', ['-Ao', 'uid=,command='])
  if (r.state !== 'ok') return null
  const uid = String(process.getuid?.() ?? -1)
  for (const line of r.out.split('\n')) {
    const m = /^\s*(\d+)\s+(.*)$/.exec(line)
    if (!m || m[1] !== uid) continue
    const cmd = m[2]
    if (!cmd.includes(`--remote-debugging-port=${cdpPort()}`) || cmd.includes('--type=')) continue
    const d = /--user-data-dir=(.+?)(?= --|$)/.exec(cmd)
    if (d) return d[1]
  }
  return null
}

/** Ask the browser on the port to quit the way its menu does, so it flushes its profile. */
export async function quitPortChrome(): Promise<void> {
  const v = await fetch(`http://127.0.0.1:${cdpPort()}/json/version`, { signal: AbortSignal.timeout(2000) })
  const ws = ((await v.json()) as { webSocketDebuggerUrl: string }).webSocketDebuggerUrl
  const s = await connect(ws, { timeout: 3000 })
  try {
    await s.send('Browser.close', {}, 3000).catch(() => {})
  } finally {
    s.close()
  }
}

/** Start the broker detached, and wait until Chrome answers through it. */
export async function startBroker(chrome: string, profile: string, chromeLog: string): Promise<{ ok: true; seconds: number } | { ok: false; reason: string }> {
  const refused = guardedStartRefusal(allowlistDir())
  if (refused) return { ok: false, reason: refused }
  const start = Date.now()
  mkdirSync(brokerDir(), { recursive: true, mode: 0o700 })
  const logFd = openSync(brokerLogPath(), 'a', 0o600)
  // Our own entry point, so the broker is exactly this build of the CLI.
  // The context goes on the command line. The entry point decides the context
  // from `--context`, a session or BAC_CONTEXT, and drops an inherited
  // BROWSER_AUTOMATION_CONTEXT, so passing that down started a context's broker
  // as the user's own. BAC_CONTEXT is cleared for the same reason the other way:
  // the user's own broker must not become a project default's.
  // windowsHide: the broker is a console process, and detached it would get a
  // console window of its own on Windows. Chrome, its child, is not hidden.
  const ctx = activeContextName()
  const { BAC_CONTEXT: _project, ...env } = process.env
  const self = selfCommand(['broker', '--chrome', chrome, '--profile', profile, '--log', chromeLog, ...(ctx ? ['--context', ctx] : [])])
  const child = spawn(self.file, self.args, {
    detached: true,
    stdio: ['ignore', logFd, logFd],
    windowsHide: true,
    env,
  })
  child.unref()
  // A cold start against a long-lived profile measured 10–16s (see the launch
  // script); 60s, as there.
  // Poll often: Chrome usually answers well under a second after it starts, and
  // every poll interval is time `launch` waits for nothing.
  while (Date.now() - start < 60_000) {
    if (await pipeUp(1000)) return { ok: true, seconds: Math.round((Date.now() - start) / 1000) }
    // Exit 0 with the socket served: another `launch` came first and its broker has
    // the browser, so ours stepped aside. That Chrome may still be starting: wait for it.
    if (child.exitCode !== null && !(child.exitCode === 0 && await socketAnswers(socketPath(), 1000))) break
    await sleep(50)
  }
  // The broker quitting before Chrome answered is a different failure from a
  // slow Chrome, and "did not answer within 60s" after two seconds sent the
  // reader looking at Chrome. Say the broker stopped, and what it said.
  // A clean exit means another `launch` won and its Chrome answers: ours came a
  // moment too early to see it. Two sessions starting Chrome at once is all it takes.
  if (child.exitCode === 0 && (await pipeUp(5000))) return { ok: true, seconds: Math.round((Date.now() - start) / 1000) }
  if (child.exitCode !== null) {
    return {
      ok: false,
      reason: `the broker stopped (exit ${child.exitCode}) before Chrome answered.${brokerSaid()}${refusedDevTools(chromeLog)} Broker log: ${brokerLogPath()}; Chrome's log: ${chromeLog}`,
    }
  }
  return {
    ok: false,
    reason: `Chrome did not answer on ${socketPath()} within 60s.${refusedDevTools(chromeLog)} Broker log: ${brokerLogPath()}; Chrome's log: ${chromeLog}`,
  }
}

/** The last line the broker wrote to its log, quoted, or nothing. */
function brokerSaid(): string {
  let tail = ''
  try { tail = readFileSync(brokerLogPath(), 'utf8').slice(-4096) } catch { return '' }
  const last = tail.trim().split('\n').filter(Boolean).pop()
  return last ? ` It said: "${last.trim()}".` : ''
}

/**
 * Chrome runs, but refused DevTools on the pipe, and says why only in its log.
 * It refuses remote debugging on its DEFAULT profile, and decides which that is
 * from its app-data folder: on Windows with USERPROFILE pointed elsewhere it
 * could not find that folder, took our profile for its default, and the launch
 * timed out with nothing else to go on (2026-10-27).
 */
function refusedDevTools(chromeLog: string): string {
  let tail = ''
  try { tail = readFileSync(chromeLog, 'utf8').slice(-16384) } catch { return '' }
  if (!tail.includes('requires a non-default data directory')) return ''
  return ' Chrome refused DevTools: it took this profile for its default one ("DevTools remote debugging requires a'
    + ' non-default data directory"). It decides that from its own app-data folder, so this happens when it cannot'
    + ` find that folder: check that ${process.platform === 'win32' ? 'USERPROFILE and LOCALAPPDATA are' : 'HOME is'} this account's own.`
}

/**
 * Quit the pipe Chrome and wait for the broker to go, which is when Chrome has
 * exited and released the profile. Browser.close first, so the profile is
 * flushed; the broker's own SIGTERM path next; SIGKILL only after that.
 */
export async function stopBroker(log: (s: string) => void, { hung = false } = {}): Promise<void> {
  const st = brokerState()
  // The state file goes with the broker; on Windows there is no socket file to watch.
  const gone = () => !alive(st?.brokerPid) && !alive(st?.chromePid) && !existsSync(brokerStatePath())
  // A hung Chrome has already not answered; asking it to close over CDP and
  // waiting 15s for that only delays the signals.
  if (!hung) {
    await closeBrowser().catch(() => {})
    for (let i = 0; i < 60 && !gone(); i++) await sleep(250)
  }
  if (gone()) return
  if (alive(st?.brokerPid)) {
    log('Chrome did not quit within 15s of being asked; asking the broker to stop it.')
    process.kill(st!.brokerPid, 'SIGTERM')
    for (let i = 0; i < 100 && !gone(); i++) await sleep(250)
  }
  if (gone()) return
  log('Still running after 40s; sending SIGKILL.')
  for (const pid of [st?.chromePid, st?.brokerPid]) if (alive(pid)) process.kill(pid!, 'SIGKILL')
  for (let i = 0; i < 20 && (alive(st?.chromePid) || alive(st?.brokerPid)); i++) await sleep(250)
  if (alive(st?.chromePid)) throw new Error(`Chrome (pid ${st?.chromePid}) would not exit, even on SIGKILL. Not relaunching on top of it.`)
}
