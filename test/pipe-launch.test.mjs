// `launch` on the pipe, next to a browser of the same account still on the port.
//
// ⛔ The regression this pins: `launch --restart` used to quit ANY browser of
// this account on the debugging port. Driven from a test HOME, it found the
// operator's real automation Chrome on :9223 — a different profile entirely —
// and quit it, closing every tab in it (2026-10-14). A port browser is this
// launch's business only when it holds the profile this launch opens.
//
// The "browser on the port" here is a sleeping node process carrying the two
// flags `launch` reads off the process list; nothing listens anywhere.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const CLI = join(here, '..', 'dist', 'index.js')
const FAKE = join(here, 'fake-chrome-pipe.mjs')
// A port nothing real uses, so this can never meet a real browser either.
const PORT = String(40000 + (process.pid % 20000))

function setup() {
  const home = mkdtempSync('/tmp/ba-launch-')
  const env = { ...process.env, HOME: home, NO_COLOR: '1', BROWSER_AUTOMATION_PORT: PORT, BROWSER_AUTOMATION_CHROME: FAKE }
  delete env.BROWSER_AUTOMATION_CDP
  delete env.BROWSER_AUTOMATION_PROFILE
  return { home, env, profile: join(home, '.browser-automation', 'chrome-profile') }
}

function portBrowser(profile) {
  return spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', '--', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`], { stdio: 'ignore' })
}

function cli(env, ...argv) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...argv], { env, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    child.stdout.on('data', (d) => { out += d })
    child.stderr.on('data', (d) => { out += d })
    child.on('close', (code) => resolve({ code, out }))
  })
}

function stopBroker(home) {
  try {
    const st = JSON.parse(readFileSync(join(home, '.browser-automation', 'broker.json'), 'utf8'))
    process.kill(st.brokerPid, 'SIGTERM')
  } catch { /* none started */ }
}

const alive = (pid) => { try { process.kill(pid, 0); return true } catch { return false } }

test('launch --restart leaves a port browser on ANOTHER profile alone, and says it is there', async () => {
  const { home, env } = setup()
  const other = portBrowser('/somewhere/else')
  try {
    const r = await cli(env, 'launch', '--restart')
    assert.equal(r.code, 0, r.out)
    assert.match(r.out, /also has a browser listening on port/)
    assert.ok(alive(other.pid), 'launch --restart killed a browser that was not its own')
  } finally {
    other.kill('SIGKILL')
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('without --restart, a port browser on THIS profile stops the launch with the way out', async () => {
  const { home, env, profile } = setup()
  const same = portBrowser(profile)
  try {
    const r = await cli(env, 'launch')
    assert.notEqual(r.code, 0)
    assert.match(r.out, /launch --restart/)
    assert.ok(alive(same.pid))
  } finally {
    same.kill('SIGKILL')
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

// Login contexts moved onto the pipe too (each was its own Chrome on a TCP port
// of its own until 0.7.0, reachable by anything on the computer).
const ctxState = (home, name) => join(home, '.browser-automation', 'contexts', name, 'broker.json')
const readState = (f) => { try { return JSON.parse(readFileSync(f, 'utf8')) } catch { return null } }
const stopAt = (f) => { const st = readState(f); if (st && alive(st.brokerPid)) process.kill(st.brokerPid, 'SIGTERM') }

test('launch --context starts the context\'s own broker, beside the person\'s, on a socket of its own', async () => {
  const { home, env } = setup()
  try {
    const c = await cli(env, 'launch', '--context', 'work')
    assert.equal(c.code, 0, c.out)
    assert.match(c.out, /launched on the pipe/)
    assert.match(c.out, /No debugging port is open/)
    const work = readState(ctxState(home, 'work'))
    assert.ok(work, 'the context\'s broker wrote its state in the context\'s folder')
    assert.equal(work.socket, join(home, '.browser-automation', 'contexts', 'work', 'cdp.sock'))
    assert.equal(readState(join(home, '.browser-automation', 'broker.json')), null, 'and did not start the person\'s')

    const own = await cli(env, 'launch')
    assert.equal(own.code, 0, own.out)
    const mine = readState(join(home, '.browser-automation', 'broker.json'))
    assert.ok(mine, 'the person\'s broker is separate')
    assert.notEqual(mine.socket, work.socket)
    assert.notEqual(mine.chromePid, work.chromePid, 'two Chromes, not one')

    const list = await cli(env, 'context')
    assert.match(list.out, /\(your automation Chrome\)\s+\[running\]/)
    assert.match(list.out, /work\s+\[running\]/)
    assert.equal((await cli(env, 'launch', '--context', 'work', '--status')).code, 0)
  } finally {
    stopAt(ctxState(home, 'work'))
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('a context whose socket path would be too long for a Unix socket gets a short one', async () => {
  const { home, env } = setup()
  const name = 'a-context-name-long-enough-to-push-the-path-past-the-limit-0123'
  try {
    const c = await cli(env, 'launch', '--context', name)
    assert.equal(c.code, 0, c.out)
    const st = readState(ctxState(home, name))
    assert.ok(st, c.out)
    assert.ok(st.socket.startsWith(join(home, '.browser-automation', 'sockets') + '/'), st.socket)
    assert.ok(Buffer.byteLength(st.socket) <= 100, st.socket)
  } finally {
    stopAt(ctxState(home, name))
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

// ⛔ A broker that accepts connections while its Chrome never answers. Found on
// mbp21's rig account on 2026-11-16: the 0.7.1 broker had been up since 11-06,
// every client got no answer through cdp.sock, and `launch` refused to replace a
// broker that was "already serving", so the brand app's first-run check failed
// until somebody killed both pids by hand. Its two renderers had been at 100%
// CPU for days.
//
// The fake stops answering once FAKE_HANG_FILE holds its pid. broker.json's
// startedAt is backdated, because a broker younger than a cold start is starting,
// not hung (see the next test).
function hangIt(home, env, { backdate = true } = {}) {
  const statePath = join(home, '.browser-automation', 'broker.json')
  const st = JSON.parse(readFileSync(statePath, 'utf8'))
  if (backdate) writeFileSync(statePath, JSON.stringify({ ...st, startedAt: '2026-11-06T09:00:00.000Z' }))
  writeFileSync(env.FAKE_HANG_FILE, String(st.chromePid))
  return st
}

test('a hung broker: --status and doctor say so, and launch replaces it', async () => {
  const { home, env } = setup()
  env.FAKE_HANG_FILE = join(home, 'hang')
  try {
    assert.equal((await cli(env, 'launch')).code, 0)
    const old = hangIt(home, env)

    const status = await cli(env, 'launch', '--status')
    assert.equal(status.code, 1, status.out)
    assert.match(status.out, /hung/i)
    assert.ok(alive(old.brokerPid), '--status must never stop anything')

    const doctor = await cli(env, 'doctor')
    assert.match(doctor.out, /hung/i)

    const r = await cli(env, 'launch')
    assert.equal(r.code, 0, r.out)
    assert.match(r.out, /replac/i)
    assert.ok(!alive(old.brokerPid), 'the hung broker is still running')
    assert.ok(!alive(old.chromePid), 'the hung Chrome is still running')
    const now = JSON.parse(readFileSync(join(home, '.browser-automation', 'broker.json'), 'utf8'))
    assert.notEqual(now.brokerPid, old.brokerPid)
    assert.equal((await cli(env, 'launch', '--status')).code, 0)
  } finally {
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('a broker younger than a cold start is starting, not hung, and nothing stops it', async () => {
  const { home, env } = setup()
  env.FAKE_HANG_FILE = join(home, 'hang')
  try {
    assert.equal((await cli(env, 'launch')).code, 0)
    const st = hangIt(home, env, { backdate: false })
    const status = await cli(env, 'launch', '--status')
    assert.equal(status.code, 1, status.out)
    assert.match(status.out, /starting/i)
    assert.doesNotMatch(status.out, /hung/i)
    assert.ok(alive(st.brokerPid) && alive(st.chromePid))
  } finally {
    stopBroker(home)
    try { const st = JSON.parse(readFileSync(join(home, '.browser-automation', 'broker.json'), 'utf8')); process.kill(st.chromePid, 'SIGKILL') } catch {}
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

// 2026-12-23: listing every process hung on a Mac up for two weeks, and the hung
// `ps` did not go away when killed. Here a killed one leaves its child holding
// the output pipe, which keeps a caller that waits for it waiting all the same.
test('a system that never lists its processes hangs neither launch, doctor nor context', { skip: process.platform === 'win32' }, async () => {
  const { home, env } = setup()
  const bin = join(home, 'bin')
  mkdirSync(bin)
  for (const f of ['ps', 'pgrep']) writeFileSync(join(bin, f), '#!/bin/sh\nsleep 45\n', { mode: 0o755 })
  env.PATH = `${bin}:${env.PATH}`
  env.BROWSER_AUTOMATION_LIST_TIMEOUT = '300'
  const timed = async (...argv) => {
    const t = Date.now()
    const r = await cli(env, ...argv)
    assert.ok(Date.now() - t < 40000, `${argv[0]} waited for the listing: ${r.out}`)
    return r
  }
  try {
    const l = await timed('launch')
    assert.equal(l.code, 0, l.out)
    assert.match(l.out, /did not list its running programs/)
    assert.match((await timed('doctor')).out, /did not list its running programs/)
    assert.match((await timed('context')).out, /\(your automation Chrome\)\s+\[running\]/)
  } finally {
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('a profile is never moved while it is unknown whether a Chrome has it open', { skip: process.platform !== 'darwin' }, async () => {
  const { home, env } = setup()
  const legacy = join(home, 'Library', 'Application Support', 'Google', 'Chrome', 'browser-automation')
  mkdirSync(legacy, { recursive: true })
  const bin = join(home, 'bin')
  mkdirSync(bin)
  writeFileSync(join(bin, 'pgrep'), '#!/bin/sh\nsleep 45\n', { mode: 0o755 })
  const r = await cli({ ...env, PATH: `${bin}:${env.PATH}`, BROWSER_AUTOMATION_LIST_TIMEOUT: '300' }, 'profile', '--migrate')
  try {
    assert.match(r.out, /was not moved/)
    assert.ok(existsSync(legacy), 'the profile was moved')
  } finally {
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('goto starts Chrome again after it is gone, once, however many sessions ask', async () => {
  const { home, env } = setup()
  const state = join(home, '.browser-automation', 'broker.json')
  try {
    const first = await cli(env, 'goto', '-s', 'a', 'about:blank')
    assert.equal(first.code, 0, first.out)
    const was = readState(state)
    process.kill(was.chromePid, 'SIGKILL')
    for (let i = 0; i < 100 && alive(was.brokerPid); i++) await new Promise((r) => setTimeout(r, 50))
    assert.ok(!alive(was.brokerPid), 'the broker outlived its Chrome')

    // A Chrome that takes a while to answer: the ones that came second must wait for it.
    const slow = { ...env, FAKE_START_MS: '3000' }
    const again = await Promise.all(['a', 'b', 'c'].map((s) => cli(slow, 'goto', '-s', s, 'about:blank')))
    for (const r of again) assert.equal(r.code, 0, r.out)
    assert.ok(again.some((r) => /Chrome was not running/.test(r.out)), again[0].out)
    const now = readState(state)
    assert.ok(alive(now.brokerPid) && now.brokerPid !== was.brokerPid)
    const list = await cli(env, 'list')
    for (const s of ['a', 'b', 'c']) assert.match(list.out, new RegExp(`\\b${s}\\b`), 'all three are in the one Chrome')
  } finally {
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('goto never replaces a Chrome that is there but does not answer', async () => {
  const { home, env } = setup()
  env.FAKE_HANG_FILE = join(home, 'hang')
  const state = join(home, '.browser-automation', 'broker.json')
  try {
    const l = await cli(env, 'launch')
    assert.equal(l.code, 0, l.out)
    const was = hangIt(home, env)
    const r = await cli(env, 'goto', '-s', 'a', 'about:blank')
    assert.notEqual(r.code, 0, r.out)
    assert.doesNotMatch(r.out, /Chrome was not running/)
    assert.equal(readState(state).brokerPid, was.brokerPid)
    assert.ok(alive(was.brokerPid))
  } finally {
    stopBroker(home)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})
