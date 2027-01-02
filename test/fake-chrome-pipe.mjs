#!/usr/bin/env node
// A fake Chrome for the DevTools PIPE: what the broker starts in place of the
// real one. It reads NUL-terminated JSON on fd 3 and writes it on fd 4, as
// Chrome does under --remote-debugging-pipe, and exits when the pipe closes, as
// Chrome does (measured on Chrome 155).
//
// Its one trick: `Runtime.evaluate` answers with the id of the TARGET the
// session is attached to, so a test can tell whether a command reached the tab
// it named and nobody else's.
import { appendFileSync, readFileSync } from 'node:fs'
import { Socket } from 'node:net'

// Test hooks: FAKE_ATTACH_DELAY_MS answers an attach late, as a slow Chrome
// does; FAKE_EVENTS names a file that gets one line per attach, detach and method.
const attachDelay = Number(process.env.FAKE_ATTACH_DELAY_MS || 0)
// FAKE_WEDGED_MS plays a wedged Chrome (short of memory, say): asked to close,
// it stops reading its pipe, so what is written to it backs up, and exits only
// this long after.
const wedged = Number(process.env.FAKE_WEDGED_MS || 0)
const record = (line) => { if (process.env.FAKE_EVENTS) appendFileSync(process.env.FAKE_EVENTS, line + '\n') }
// The flags it was started with, for tests of what the broker asks of Chrome.
record(`argv ${process.argv.slice(2).join(' ')}`)

// Sockets on the inherited pipe fds, not fs streams: an fs stream reads a pipe
// with a blocking read() on the thread pool, and process.exit then waits on it.
const input = new Socket({ fd: 3, readable: true, writable: false })
const output = new Socket({ fd: 4, readable: false, writable: true })
const send = (m) => output.write(JSON.stringify(m) + '\0')

let n = 0
// FAKE_START_URL: the first tab's page, as a tab Chrome restored at startup would be.
const targets = new Map([['T0', { targetId: 'T0', type: 'page', title: '', url: process.env.FAKE_START_URL || 'about:blank' }]])
const sessions = new Map() // sessionId -> targetId
// The allowlist guard (core/broker.ts): Target.setAutoAttach at the browser
// level attaches a session of the broker's own to each tab, and Fetch.enable on
// it pauses the tab's page loads until the broker continues or fails them.
let autoAttach = false
const fetchFor = new Map() // targetId -> the session that enabled Fetch
const pausedLoads = new Map() // requestId -> { navigate message, targetId }
function guardAttach(targetId, waiting) {
  const sessionId = `G${++n}`
  sessions.set(sessionId, targetId)
  record(`autoattach ${targetId}`)
  send({ method: 'Target.attachedToTarget', params: { sessionId, targetInfo: targets.get(targetId), waitingForDebugger: waiting } })
}
function finishNavigate(m, targetId, url) {
  if (targets.has(targetId)) targets.get(targetId).url = url
  send({ id: m.id, result: { frameId: targetId, loaderId: 'L1' }, sessionId: m.sessionId })
  setTimeout(() => send({ method: 'Page.loadEventFired', params: { timestamp: 1 }, sessionId: m.sessionId }), 10)
}

// FAKE_HANG_FILE names a file; once it holds this fake's pid, the fake reads
// the pipe and answers nothing, as the rig account's Chrome did for ten days
// (2026-11-06 to 16): the broker kept accepting connections, Chrome never replied.
const hung = () => {
  try { return readFileSync(process.env.FAKE_HANG_FILE, 'utf8').trim() === String(process.pid) } catch { return false }
}

// FAKE_START_MS: how long after its start this Chrome first answers anything.
const readyAt = Date.now() + Number(process.env.FAKE_START_MS || 0)

function handle(m) {
  if (Date.now() < readyAt) return void setTimeout(() => handle(m), readyAt - Date.now() + 1)
  if (process.env.FAKE_HANG_FILE && hung()) return record(`hung ${m.method}`)
  // Every method, and whether it came on a tab's session, for tests that need to
  // know which Chrome did the work (contexts.test.mjs).
  record(`method ${m.sessionId ? 'page' : 'browser'} ${m.method}`)
  const reply = (result) => send({ id: m.id, result, ...(m.sessionId ? { sessionId: m.sessionId } : {}) })
  const error = (message) => send({ id: m.id, error: { code: -32602, message }, ...(m.sessionId ? { sessionId: m.sessionId } : {}) })
  switch (m.method) {
    case 'Browser.getVersion': return reply({ product: 'FakeChrome/1.0' })
    case 'Browser.close':
      if (wedged) { input.pause(); return setTimeout(() => process.exit(0), wedged) }
      reply({}); return setTimeout(() => process.exit(0), 50)
    case 'Target.getTargets': return reply({ targetInfos: [...targets.values(), { targetId: 'UI', type: 'browser_ui', title: '', url: '' }] })
    case 'Target.createTarget': {
      const targetId = `T${process.pid * 1000 + ++n}` // as in real Chrome, never an id from before a restart
      targets.set(targetId, { targetId, type: 'page', title: '', url: m.params.url })
      reply({ targetId })
      if (autoAttach) guardAttach(targetId, true)
      return
    }
    case 'Target.setAutoAttach': {
      autoAttach = m.params.autoAttach === true
      reply({})
      if (autoAttach) for (const t of targets.keys()) guardAttach(t, false)
      return
    }
    case 'Fetch.enable': {
      const t = sessions.get(m.sessionId)
      if (t) fetchFor.set(t, m.sessionId)
      return reply({})
    }
    case 'Fetch.continueRequest':
    case 'Fetch.failRequest': {
      const p = pausedLoads.get(m.params.requestId)
      reply({})
      if (!p) return
      pausedLoads.delete(m.params.requestId)
      record(`${m.method === 'Fetch.continueRequest' ? 'load-continued' : 'load-blocked'} ${p.url}`)
      if (m.method === 'Fetch.continueRequest') return finishNavigate(p.m, p.targetId, p.url)
      return send({ id: p.m.id, result: { frameId: p.targetId, loaderId: 'L1', errorText: 'net::ERR_BLOCKED_BY_CLIENT' }, sessionId: p.m.sessionId })
    }
    case 'Target.closeTarget': {
      const ok = targets.delete(m.params.targetId)
      for (const [s, t] of sessions) {
        if (t !== m.params.targetId) continue
        sessions.delete(s)
        send({ method: 'Target.detachedFromTarget', params: { sessionId: s, targetId: t } })
      }
      return reply({ success: ok })
    }
    case 'Target.attachToTarget': {
      if (!targets.has(m.params.targetId)) return error('No target with given id found')
      const sessionId = `S${++n}`
      sessions.set(sessionId, m.params.targetId)
      record(`attach ${sessionId}`)
      // Real Chrome reports a flattened attach as a browser-level event too, the
      // way it reports its own auto-attaches; the broker must not mistake the one
      // for the other (measured on Chrome 158).
      send({ method: 'Target.attachedToTarget', params: { sessionId, targetInfo: targets.get(m.params.targetId), waitingForDebugger: false } })
      if (attachDelay) return setTimeout(() => reply({ sessionId }), attachDelay)
      return reply({ sessionId })
    }
    case 'Page.navigate': {
      // As a page does: answered, then its load event on the same session. With
      // a guard's Fetch on the tab, the load waits for its verdict first.
      const t = sessions.get(m.sessionId)
      const guard = t && fetchFor.get(t)
      if (guard) {
        const requestId = `R${++n}`
        pausedLoads.set(requestId, { m, targetId: t, url: m.params.url })
        return send({ method: 'Fetch.requestPaused', params: { requestId, request: { url: m.params.url }, frameId: t, resourceType: 'Document' }, sessionId: guard })
      }
      if (t && targets.has(t)) targets.get(t).url = m.params.url
      reply({ frameId: 'F1', loaderId: 'L1' })
      return setTimeout(() => send({ method: 'Page.loadEventFired', params: { timestamp: 1 }, sessionId: m.sessionId }), 10)
    }
    case 'Target.detachFromTarget': sessions.delete(m.params.sessionId); record(`detach ${m.params.sessionId}`); return reply({})
    case 'Runtime.evaluate': {
      const t = sessions.get(m.sessionId)
      if (!t) return error('no session')
      // The page's password fields, as core/scrub.ts asks for them: one fake value.
      if (/input\[type=password/.test(m.params.expression)) return reply({ result: { type: 'object', value: ['fake-password-1234'] } })
      const value = m.params.expression === '1+1' ? 2 : `${t}:${m.params.expression}`
      return reply({ result: { type: typeof value, value } })
    }
    case 'Page.captureScreenshot': return reply({ data: Buffer.from('fake png').toString('base64') })
    default: return reply({})
  }
}

let buf = ''
input.setEncoding('utf8')
input.on('data', (d) => {
  buf += d
  let i
  while ((i = buf.indexOf('\0')) >= 0) {
    const raw = buf.slice(0, i)
    buf = buf.slice(i + 1)
    handle(JSON.parse(raw))
  }
})
input.on('end', () => process.exit(0))
