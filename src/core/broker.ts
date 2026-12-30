// The pipe broker: owns Chrome's DevTools pipe and serves it to this OS user only.
//
// # Why there is a process at all
//
// Chrome's `--remote-debugging-port` has no authentication: anything on the
// machine that can open a TCP connection to localhost can drive the browser,
// with every login in its profile. `--remote-debugging-pipe` opens no port —
// Chrome talks over file descriptors 3 and 4, to the process that started it and
// nobody else. But the CLI is daemonless: every command is a new process, and a
// new process cannot inherit a pipe from one that has already exited. So
// something has to hold the pipe for as long as Chrome runs. This is that
// something, and it does as little as possible:
//
//   * it starts Chrome, as its own child, with the pipe;
//   * it listens on a Unix socket in a 0700 directory under ~, itself 0600, so
//     the filesystem decides who may connect: this OS user, nobody else. On
//     Windows, on a named pipe with a random name recorded only in this user's
//     state file (see socketPath() in core/cdp.ts);
//   * each connection names one target (or the browser) in its first line; the
//     broker attaches a CDP session to that target and relays the connection's
//     messages to it and that session's messages back, and detaches when the
//     connection closes.
//
// That last point is what keeps the CLI's model intact: one short connection per
// command, bound to one tab, exactly as with a per-tab WebSocket. Ids are
// rewritten on the way in, so concurrent connections cannot collide; events are
// routed by session, so they cannot cross.
//
// Chrome exits when its pipe closes (measured on Chrome 155: ~1.8s, exit code
// 0, profile flushed), so the broker going away takes the browser with it
// cleanly rather than leaving one nobody can reach.

import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { appendFileSync, chmodSync, closeSync, existsSync, linkSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createConnection, createServer, type Socket } from 'node:net'
import { dirname, join } from 'node:path'
import type { Readable, Writable } from 'node:stream'
import { decide, loadAllowlist } from './allowlist.js'

export interface BrokerOptions {
  chrome: string
  profile: string
  /** State file, lock and logs: this user's, 0700. One per Chrome (a login context has its own). */
  dir: string
  /** Where to listen. On Windows the broker picks a fresh pipe name itself (windowsPipeName). */
  socket: string
  /** Chrome's stdout/stderr — renderer-health reads it for the reason a renderer died. */
  log: string
  /** Extra Chrome flags, after ours. */
  extraArgs?: string[]
  /**
   * Enforce the site allowlist (core/allowlist.ts) on every page load in this
   * Chrome: the directory, and the login context whose file applies. Absent: off.
   */
  allowlist?: { dir: string; context?: string }
}

export interface BrokerState {
  brokerPid: number
  chromePid: number
  profile: string
  socket: string
  startedAt: string
  /** The allowlist file this broker enforces on page loads. Absent: none. */
  allowlist?: string
}

export function statePath(dir: string): string {
  return join(dir, 'broker.json')
}

const windows = process.platform === 'win32'

/** A named pipe nobody can predict, so nobody can create it before we do. */
export function windowsPipeName(): string {
  return `\\\\.\\pipe\\browser-automation-${randomUUID()}`
}

function servedSocket(dir: string): string | null {
  try { return (JSON.parse(readFileSync(statePath(dir), 'utf8')) as BrokerState).socket ?? null } catch { return null }
}

/**
 * Chrome marks itself automated (navigator.webdriver = true, the
 * AutomationControlled Blink feature) whenever it is started with
 * --remote-debugging-pipe, as it does for --enable-automation and headless; the
 * port never did. Cloudflare's Turnstile refuses a browser with that mark however
 * often the person ticks the box, so from the move to the pipe (#34, 2026-10-27)
 * claude.ai and dash.cloudflare.com stopped passing in a Chrome that had passed
 * them for months. This is the person's own headed, signed-in browser, not a
 * test harness: switch the mark off and keep the pipe.
 */
export const NO_AUTOMATION_MARK = '--disable-blink-features=AutomationControlled'

/**
 * How Chrome starts: without a window on macOS and Windows. The one moment Chrome
 * takes the screen from the app the person is using is when it opens its startup
 * window, however it is started (even `open -g`), and their typing lands in it
 * (issue #25). A tab opened later in the background makes the window behind
 * whatever is in front. Measured 2026-12-30 on clean machines, Notepad or
 * TextEdit in front, sampled every 20 ms: scripts/ci/cold-launch-front.mjs.
 * Linux keeps the startup tab: there the window manager decides, not measured.
 */
export const STARTS_WITHOUT_WINDOW = process.platform === 'darwin' || process.platform === 'win32'
export const STARTUP_ARG = STARTS_WITHOUT_WINDOW ? '--no-startup-window' : 'about:blank'

/** The flags Chrome is started with. The profile flag is also how `ps` finds it. */
export function chromeArgs(profile: string, extra: string[] = []): string[] {
  return [
    '--remote-debugging-pipe',
    NO_AUTOMATION_MARK,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    // Background tabs are where the automation works (every session's tab opens in the
    // background), and Chrome throttles them: timers once a second, lower renderer priority.
    // Measured on 18 Dec 2026: a background `goto` of a tiny local page took 1.0 or 4.0 s
    // instead of ~20 ms. Playwright and Puppeteer pass the same two switches.
    '--disable-background-timer-throttling',
    '--disable-renderer-backgrounding',
    ...extra,
    STARTUP_ARG,
  ]
}

/** Does something answer on this socket? Connect-and-close; no CDP. */
export function socketAnswers(socket: string, timeout = 1000): Promise<boolean> {
  return new Promise((resolve) => {
    const s = createConnection(socket)
    const t = setTimeout(() => { s.destroy(); resolve(false) }, timeout)
    s.on('connect', () => { clearTimeout(t); s.destroy(); resolve(true) })
    s.on('error', () => { clearTimeout(t); resolve(false) })
  })
}

type Client = { sock: Socket; sessionId: string | null; browser: boolean }

const alive = (pid: number) => {
  try { process.kill(pid, 0); return true } catch { return false }
}

/**
 * Become the one broker for this directory, or learn that another one is. Two
 * `launch` runs at once (two tabs both finding no browser) each start a broker,
 * and before either listens, the socket check below passes for both: both then
 * spawn Chrome on the same profile, one Chrome hands off to the other through
 * the profile lock and exits, and one broker's listen fails. An O_EXCL pid file
 * taken before Chrome is spawned leaves exactly one. A lock whose pid is gone
 * was left by a broker that died, and is taken over.
 *
 * The pid is written to a file of our own first and linked into place, so the
 * lock never exists without it. Created empty and written after, a broker that
 * read it in between found no pid, took it for a dead broker's, and took the
 * lock as well: two brokers, and the second one's listen failed.
 */
function takeLock(lock: string): boolean {
  const mine = `${lock}.${process.pid}`
  writeFileSync(mine, `${process.pid}\n`, { mode: 0o600 })
  try {
    for (let attempt = 0; attempt < 2; attempt++) {
      try {
        linkSync(mine, lock)
        return true
      } catch (e: any) {
        if (e.code !== 'EEXIST') throw e
        let pid = Number.NaN
        try { pid = Number.parseInt(readFileSync(lock, 'utf8'), 10) } catch (r: any) { if (r.code !== 'ENOENT') throw r }
        if (Number.isInteger(pid) && pid > 0 && alive(pid)) return false
        rmSync(lock, { force: true })
      }
    }
    return false
  } finally {
    rmSync(mine, { force: true })
  }
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export async function runBroker(o: BrokerOptions): Promise<void> {
  // Everything this creates is for this user only, whatever the umask says.
  process.umask(0o077)
  const dir = o.dir
  for (const d of windows ? [dir] : [dir, dirname(o.socket)]) {
    mkdirSync(d, { recursive: true, mode: 0o700 })
    chmodSync(d, 0o700)
  }
  const lock = join(dir, 'broker.lock')
  if (!takeLock(lock)) {
    // Another broker is starting or running here. Wait until it serves, then
    // leave the browser to it: the launch that started us finds it on the socket.
    // (On Windows its pipe has a name of its own, read from its state file.)
    for (let i = 0; i < 240; i++) {
      const theirs = windows ? servedSocket(dir) : o.socket
      if (theirs && await socketAnswers(theirs)) return
      await sleep(250)
    }
    throw new Error(`another broker holds ${lock}, but nothing answered on ${o.socket} within 60s`)
  }
  const releaseLock = () => {
    try { if (readFileSync(lock, 'utf8').trim() === String(process.pid)) rmSync(lock, { force: true }) } catch {}
  }
  try {
    await serve(o, releaseLock)
  } finally {
    releaseLock()
  }
}

async function serve(o: BrokerOptions, releaseLock: () => void): Promise<void> {
  const dir = o.dir
  if (!windows && existsSync(o.socket)) {
    if (await socketAnswers(o.socket)) throw new Error(`a broker is already serving ${o.socket}`)
    rmSync(o.socket, { force: true }) // left behind by one that died
  }

  const logFd = openSync(o.log, 'a', 0o600)
  // Not windowsHide: this is the headed browser a person is meant to see.
  const chrome = spawn(o.chrome, chromeArgs(o.profile, o.extraArgs), {
    stdio: ['ignore', logFd, logFd, 'pipe', 'pipe'],
  })
  closeSync(logFd)
  const toChrome = chrome.stdio[3] as Writable
  const fromChrome = chrome.stdio[4] as Readable

  // ── Ids and routing ──────────────────────────────────────────────────────
  let nextId = 1
  // A command from a client, by the id we gave it: whose it was and its own id.
  const relayed = new Map<number, { client: Client; id: number }>()
  // A command of our own (attach/detach), by id.
  const own = new Map<number, (msg: any) => void>()
  const bySession = new Map<string, Client>()
  const clients = new Set<Client>()
  // Every open connection, attached yet or not: cleanup hangs up on all of them.
  const socks = new Set<Socket>()
  // The allowlist guard's own sessions, one per tab: sessionId -> targetId.
  const guarded = new Map<string, string>()
  // Attaches in flight for CLIENTS, by target. Chrome reports every attach as a
  // browser-level Target.attachedToTarget, the clients' too; this is how the
  // guard tells its own auto-attached sessions from theirs.
  const clientAttaching = new Map<string, number>()

  const tell = (c: Client, msg: object) => {
    if (!c.sock.destroyed) c.sock.write(JSON.stringify(msg) + '\n')
  }

  // ── The pipe going away before Chrome does ───────────────────────────────
  // Asked to stop, the broker ends its side of the pipe once Chrome has had 10s
  // to quit; Chrome can also break it, or close it, and take a while to exit.
  // Until Chrome exits, connections stay open and keep sending. A write to the
  // ended pipe emits ERR_STREAM_WRITE_AFTER_END (while a wedged Chrome is not
  // reading, the end() is still pending and the write is "after end"); with no
  // listener that error killed the broker without cleanup (mbp21, 2026-11-13),
  // leaving its state file and socket behind. So: never write to a pipe that is
  // gone, listen for its errors, and once it is gone answer every command with
  // an error and hang up, as when Chrome exits. Chrome exiting still ends us.
  let pipeGone: string | null = null
  const losePipe = (why: string) => {
    if (pipeGone) return
    pipeGone = why
    try { appendFileSync(o.log, `browser-automation broker: Chrome's DevTools pipe is gone (${why}); waiting for Chrome to exit\n`) } catch {}
    for (const [id, r] of relayed) { relayed.delete(id); tell(r.client, { id: r.id, error: { code: -32000, message: `Chrome is shutting down: ${why}` } }) }
    for (const [id, resolve] of own) { own.delete(id); resolve({ error: { message: why } }) }
    for (const s of socks) s.end()
  }
  toChrome.on('error', (e) => losePipe(`writing to it failed: ${e.message}`))
  toChrome.on('close', () => losePipe('it closed'))
  fromChrome.on('error', (e) => losePipe(`reading from it failed: ${e.message}`))
  const toPipe = (msg: object): boolean => {
    if (pipeGone || toChrome.writableEnded || toChrome.destroyed) return false
    toChrome.write(JSON.stringify(msg) + '\0')
    return true
  }
  const ask = (method: string, params: object): Promise<any> =>
    new Promise((resolve) => {
      if (pipeGone) return resolve({ error: { message: `Chrome is shutting down: ${pipeGone}` } })
      const id = nextId++
      own.set(id, resolve)
      if (!toPipe({ id, method, params })) { own.delete(id); resolve({ error: { message: 'Chrome is shutting down: its DevTools pipe is closed' } }) }
    })

  let buf = ''
  fromChrome.setEncoding('utf8')
  fromChrome.on('data', (chunk: string) => {
    buf += chunk
    let end: number
    while ((end = buf.indexOf('\0')) >= 0) {
      const raw = buf.slice(0, end)
      buf = buf.slice(end + 1)
      let msg: any
      try { msg = JSON.parse(raw) } catch { continue }
      if (typeof msg.id === 'number') {
        const mine = own.get(msg.id)
        if (mine) { own.delete(msg.id); mine(msg); continue }
        const r = relayed.get(msg.id)
        if (!r) continue
        relayed.delete(msg.id)
        const { sessionId: _drop, ...rest } = msg
        tell(r.client, { ...rest, id: r.id })
        continue
      }
      if (msg.sessionId) {
        if (guarded.has(msg.sessionId)) {
          if (msg.method === 'Fetch.requestPaused') onPaused(msg.sessionId, msg.params)
          continue
        }
        const c = bySession.get(msg.sessionId)
        if (c) tell(c, { method: msg.method, params: msg.params })
        continue
      }
      // The guard's sessions are the broker's own: they are not the clients' business.
      if (o.allowlist && msg.method === 'Target.attachedToTarget') {
        const t = msg.params?.targetInfo?.targetId
        const pending = t ? clientAttaching.get(t) ?? 0 : 0
        if (pending > 0) {
          // A client's attach: theirs to see, as before.
          if (pending === 1) clientAttaching.delete(t)
          else clientAttaching.set(t, pending - 1)
        } else {
          onAttached(msg.params)
          continue
        }
      }
      if (msg.method === 'Target.detachedFromTarget' && guarded.delete(msg.params?.sessionId)) continue
      // Browser-level event. A session ending means its tab is gone: hang up on
      // the connection that held it, as Chrome closes a closed tab's WebSocket.
      if (msg.method === 'Target.detachedFromTarget') {
        const c = bySession.get(msg.params?.sessionId)
        if (c) { bySession.delete(msg.params.sessionId); c.sessionId = null; c.sock.end() }
      }
      for (const c of clients) if (c.browser) tell(c, { method: msg.method, params: msg.params })
    }
  })

  // ── The allowlist guard ──────────────────────────────────────────────────
  // With an allowlist, the broker auto-attaches to every target (new tabs wait
  // for it), turns on request interception for documents in each tab, and then
  // lets the tab run. Each top-level document request is paused, judged against
  // the list, and continued or failed. Frames inside a page are not judged: the
  // page that holds them was. Anything that goes wrong here refuses the load.
  const blockedLog = join(dir, 'allowlist.log')
  const onAttached = (p: any) => {
    const sessionId: string | undefined = p?.sessionId
    const info = p?.targetInfo
    if (!sessionId || !info) return
    if (info.type === 'page') {
      guarded.set(sessionId, info.targetId)
      toPipe({ id: nextId++, method: 'Fetch.enable', params: { patterns: [{ urlPattern: '*', resourceType: 'Document', requestStage: 'Request' }] }, sessionId })
      toPipe({ id: nextId++, method: 'Runtime.runIfWaitingForDebugger', params: {}, sessionId })
      return
    }
    // Not a tab (a worker, say): let it run and let go of it.
    toPipe({ id: nextId++, method: 'Runtime.runIfWaitingForDebugger', params: {}, sessionId })
    toPipe({ id: nextId++, method: 'Target.detachFromTarget', params: { sessionId } })
  }
  const onPaused = (sessionId: string, p: any) => {
    const requestId = p?.requestId
    if (!requestId) return
    const targetId = guarded.get(sessionId)
    const url: string = p?.request?.url ?? ''
    const topLevel = p?.frameId === targetId
    let allowed = !topLevel
    let why = 'a frame inside a page'
    if (topLevel) {
      try {
        const d = decide(url, loadAllowlist(o.allowlist!.dir, o.allowlist!.context))
        allowed = d.allowed
        why = d.why
      } catch (e) {
        allowed = false
        why = `the allowlist check failed: ${e instanceof Error ? e.message : String(e)}`
      }
    }
    if (allowed) {
      toPipe({ id: nextId++, method: 'Fetch.continueRequest', params: { requestId }, sessionId })
      return
    }
    toPipe({ id: nextId++, method: 'Fetch.failRequest', params: { requestId, errorReason: 'BlockedByClient' }, sessionId })
    try { appendFileSync(blockedLog, `${new Date().toISOString()} blocked ${url}: ${why}\n`, { mode: 0o600 }) } catch {}
  }
  if (o.allowlist) {
    const r = await ask('Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: true, flatten: true })
    if (r.error) throw new Error(`could not turn on the allowlist guard: ${r.error.message}`)
    // Tabs Chrome opened before the guard was on (a restored session) were not
    // judged when they loaded. Close those on a site the list does not allow, so
    // nothing can read them either.
    const list = loadAllowlist(o.allowlist.dir, o.allowlist.context)
    const t = await ask('Target.getTargets', {})
    for (const info of t.result?.targetInfos ?? []) {
      if (info.type !== 'page' || decide(info.url ?? 'about:blank', list).allowed) continue
      toPipe({ id: nextId++, method: 'Target.closeTarget', params: { targetId: info.targetId } })
      try { appendFileSync(blockedLog, `${new Date().toISOString()} closed ${info.url}, open before the guard was on: ${decide(info.url, list).why}\n`, { mode: 0o600 }) } catch {}
    }
  }

  // ── The socket ───────────────────────────────────────────────────────────
  const server = createServer((sock) => {
    socks.add(sock)
    sock.on('close', () => socks.delete(sock))
    const c: Client = { sock, sessionId: null, browser: false }
    let attached = false
    let pending = ''
    sock.setEncoding('utf8')
    sock.on('data', async (chunk: string) => {
      pending += chunk
      let nl: number
      while ((nl = pending.indexOf('\n')) >= 0) {
        const line = pending.slice(0, nl)
        pending = pending.slice(nl + 1)
        let msg: any
        try { msg = JSON.parse(line) } catch { sock.destroy(); return }
        if (!attached) {
          attached = true
          sock.pause()
          if (msg.attach === 'browser') {
            c.browser = true
          } else if (msg.attach === 'target' && typeof msg.targetId === 'string') {
            if (o.allowlist) clientAttaching.set(msg.targetId, (clientAttaching.get(msg.targetId) ?? 0) + 1)
            const r = await ask('Target.attachToTarget', { targetId: msg.targetId, flatten: true })
            // A failed attach sends no event: forget it, so the guard does not take a later one for a client's.
            if (o.allowlist && r.error) {
              const left = (clientAttaching.get(msg.targetId) ?? 1) - 1
              if (left > 0) clientAttaching.set(msg.targetId, left)
              else clientAttaching.delete(msg.targetId)
            }
            // The connection can close while the attach is in flight (a CLI connect
            // timeout against a slow Chrome). `gone()` has then already run and found
            // nothing to undo, so registering it now would leak the session.
            if (sock.destroyed) {
              if (!r.error) toPipe({ id: nextId++, method: 'Target.detachFromTarget', params: { sessionId: r.result.sessionId } })
              return
            }
            if (r.error) {
              tell(c, { error: `target ${msg.targetId}: ${r.error.message}` })
              sock.end()
              return
            }
            c.sessionId = r.result.sessionId
            bySession.set(c.sessionId!, c)
          } else {
            tell(c, { error: 'first line must be {"attach":"browser"} or {"attach":"target","targetId":…}' })
            sock.end()
            return
          }
          clients.add(c)
          tell(c, { attached: true })
          sock.resume()
          continue
        }
        if (typeof msg.id !== 'number' || typeof msg.method !== 'string') continue
        const id = nextId++
        relayed.set(id, { client: c, id: msg.id })
        if (!toPipe({ id, method: msg.method, params: msg.params ?? {}, ...(c.sessionId ? { sessionId: c.sessionId } : {}) })) {
          relayed.delete(id)
          tell(c, { id: msg.id, error: { code: -32000, message: `Chrome is shutting down: ${pipeGone ?? 'its DevTools pipe is closed'}` } })
          sock.end()
          return
        }
      }
    })
    const gone = () => {
      if (!clients.delete(c)) return
      for (const [id, r] of relayed) if (r.client === c) relayed.delete(id)
      if (c.sessionId) {
        bySession.delete(c.sessionId)
        toPipe({ id: nextId++, method: 'Target.detachFromTarget', params: { sessionId: c.sessionId } })
      }
    }
    sock.on('close', gone)
    sock.on('error', gone)
  })

  await new Promise<void>((resolve, reject) => {
    server.once('error', reject)
    server.listen(o.socket, () => resolve())
  })
  if (!windows) chmodSync(o.socket, 0o600)

  const state: BrokerState = {
    brokerPid: process.pid,
    chromePid: chrome.pid ?? -1,
    profile: o.profile,
    socket: o.socket,
    startedAt: new Date().toISOString(),
    ...(o.allowlist ? { allowlist: join(o.allowlist.dir, `${o.allowlist.context || 'default'}.json`) } : {}),
  }
  writeFileSync(statePath(dir), JSON.stringify(state, null, 2) + '\n', { mode: 0o600 })

  const cleanup = () => {
    server.close()
    // Hang up on every connection now, so a command mid-request fails as "connection
    // closed" at once instead of waiting out its own send timeout, and so open
    // sockets don't keep this process alive.
    for (const s of socks) s.destroy()
    if (!windows) rmSync(o.socket, { force: true })
    rmSync(statePath(dir), { force: true })
    releaseLock()
  }

  // Asked to stop: quit Chrome the way its menu does, so it flushes the profile.
  // Its exit then ends us. If it will not go, close the pipe — it exits on that.
  const stop = () => {
    toPipe({ id: nextId++, method: 'Browser.close', params: {} })
    setTimeout(() => { toChrome.end(); losePipe('closed by the broker: Chrome did not quit within 10s of Browser.close') }, 10_000).unref()
    setTimeout(() => chrome.kill('SIGKILL'), 20_000).unref()
  }
  process.on('SIGTERM', stop)
  process.on('SIGINT', stop)

  await new Promise<void>((resolve) => {
    chrome.on('exit', () => resolve())
    chrome.on('error', (e) => {
      appendFileSync(o.log, `browser-automation broker: could not start ${o.chrome}: ${e.message}\n`)
      resolve()
    })
  })
  cleanup()
}
