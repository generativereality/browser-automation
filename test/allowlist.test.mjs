// The site allowlist (core/allowlist.ts), end to end through the real CLI and
// broker, against the fake pipe Chrome.
//
// What has to hold:
//   * with BROWSER_AUTOMATION_ALLOWLIST set, the broker guards every tab: a page
//     load to a site not on the list fails in the BROWSER, however it started —
//     not only when `goto` asks for it;
//   * `goto` and `new` refuse an unlisted site up front, with the reason;
//   * acting (click, eval, …) is refused on a site listed `read`, and allowed on
//     one listed `interact`; reading is allowed on both;
//   * a list that is missing or broken refuses everything, never allows it;
//   * without the variable, nothing changes.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createConnection } from 'node:net'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const CLI = join(here, '..', 'dist', 'index.js')
const FAKE = join(here, 'fake-chrome-pipe.mjs')

const home = mkdtempSync('/tmp/ba-allow-')
const lists = join(home, 'allowlist')
mkdirSync(lists)
writeFileSync(join(lists, 'default.json'), JSON.stringify({
  sites: [
    { site: 'work.test', mode: 'interact', reason: 'the system under test' },
    { site: '*.docs.test', mode: 'read' },
  ],
}))
const env = {
  ...process.env,
  HOME: home,
  NO_COLOR: '1',
  BROWSER_AUTOMATION_RENDERER_GRACE: '200',
  BROWSER_AUTOMATION_RENDERER_BUDGET: '400',
  BROWSER_AUTOMATION_ALLOWLIST: lists,
  FAKE_EVENTS: join(home, 'fake-events.log'),
}
delete env.BROWSER_AUTOMATION_CDP
delete env.BAC_CONTEXT
const sock = join(home, '.browser-automation', 'cdp.sock')
const events = () => (existsSync(env.FAKE_EVENTS) ? readFileSync(env.FAKE_EVENTS, 'utf8') : '')

function cli(argv, extraEnv = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...argv], { env: { ...env, ...extraEnv }, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    child.stdout.on('data', (d) => { out += d })
    child.stderr.on('data', (d) => { out += d })
    child.on('close', (code) => resolve({ code, out }))
  })
}

const wait = async (cond, ms = 10000) => {
  for (const end = Date.now() + ms; Date.now() < end;) {
    if (cond()) return true
    await new Promise((r) => setTimeout(r, 50))
  }
  return false
}

/** Speak to the broker directly, as any process of this user could: attach to a tab, send one command. */
function raw(targetId, method, params) {
  return new Promise((resolve, reject) => {
    const s = createConnection(sock)
    let buf = ''
    s.setEncoding('utf8')
    s.on('error', reject)
    s.on('connect', () => s.write(JSON.stringify({ attach: 'target', targetId }) + '\n'))
    s.on('data', (d) => {
      buf += d
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const msg = JSON.parse(buf.slice(0, nl))
        buf = buf.slice(nl + 1)
        if (msg.attached) s.write(JSON.stringify({ id: 1, method, params }) + '\n')
        else if (msg.id === 1) { s.end(); resolve(msg) }
      }
    })
  })
}


/** A broker of its own, in its own home, enforcing the lists in `dir`; returns that home's env. */
async function ownBroker(t, dir, prefix) {
  const h = mkdtempSync(prefix)
  const e = { HOME: h, BROWSER_AUTOMATION_ALLOWLIST: dir, FAKE_EVENTS: join(h, 'fake-events.log') }
  const b = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(h, 'profile'), '--log', join(h, 'chrome.log')], { env: { ...env, ...e }, stdio: 'ignore' })
  t.after(async () => {
    if (b.exitCode === null) await new Promise((r) => { b.once('exit', r); b.kill('SIGKILL') })
    rmSync(h, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  })
  assert.ok(await wait(() => existsSync(join(h, '.browser-automation', 'broker.json'))), 'the broker never started')
  return e
}

let broker
test.before(async () => {
  broker = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(home, 'profile'), '--log', join(home, 'chrome.log')], { env, stdio: 'ignore' })
  assert.ok(await wait(() => existsSync(sock) && existsSync(join(dirname(sock), 'broker.json'))), 'the broker never opened its socket')
})
test.after(async () => {
  // Wait for the broker (and the fake Chrome it takes down) to be gone before
  // removing their home: a late write recreated a file during the removal.
  if (broker && broker.exitCode === null) await new Promise((r) => { broker.once('exit', r); broker.kill('SIGKILL') })
  await new Promise((r) => setTimeout(r, 200))
  rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
})

test('the broker guards every tab, and records which list it enforces', async () => {
  assert.ok(await wait(() => events().includes('method browser Target.setAutoAttach')), events())
  const st = JSON.parse(readFileSync(join(dirname(sock), 'broker.json'), 'utf8'))
  assert.equal(st.allowlist, join(lists, 'default.json'))
})

test('a load to an unlisted site fails in the browser, even when the CLI is not the one asking', async () => {
  const r = await cli(['new', '-s', 'raw'])
  assert.equal(r.code, 0, r.out)
  const targetId = JSON.parse(readFileSync(join(home, '.browser-automation', 'sessions', 'raw.json'), 'utf8')).targetId
  assert.ok(await wait(() => events().includes(`autoattach ${targetId}`)), 'the broker never attached its guard to the new tab')
  // Straight to the broker, past every check in the CLI: the browser still refuses.
  const blocked = await raw(targetId, 'Page.navigate', { url: 'https://elsewhere.test/' })
  assert.equal(blocked.result?.errorText, 'net::ERR_BLOCKED_BY_CLIENT', JSON.stringify(blocked))
  assert.match(events(), /load-blocked https:\/\/elsewhere\.test\//)
  assert.match(readFileSync(join(dirname(sock), 'allowlist.log'), 'utf8'), /blocked https:\/\/elsewhere\.test\/: elsewhere\.test is not on the allowlist/)
  const allowed = await raw(targetId, 'Page.navigate', { url: 'https://work.test/a' })
  assert.equal(allowed.result?.errorText, undefined, JSON.stringify(allowed))
  assert.match(events(), /load-continued https:\/\/work\.test\/a/)
})

test('goto and new refuse an unlisted site up front, saying why', async () => {
  const g = await cli(['goto', '-s', 'raw', 'https://elsewhere.test/'])
  assert.notEqual(g.code, 0)
  assert.match(g.out, /refused to open https:\/\/elsewhere\.test\/: elsewhere\.test is not on the allowlist/)
  const n = await cli(['new', '-s', 'other', 'https://elsewhere.test/'])
  assert.notEqual(n.code, 0)
  assert.match(n.out, /not on the allowlist/)
})

test('acting is refused on a read-only site, allowed on an interact one; reading works on both', async () => {
  const r = await cli(['new', '-s', 'docs', 'https://help.docs.test/page'])
  assert.equal(r.code, 0, r.out)
  const ev = await cli(['eval', '-s', 'docs', 'document.title'])
  assert.notEqual(ev.code, 0)
  assert.match(ev.out, /eval refused: help\.docs\.test is listed as read-only/)
  const read = await cli(['read', '-s', 'docs'])
  assert.equal(read.code, 0, read.out)
  // The bare domain is not covered by "*.docs.test".
  const bare = await cli(['new', '-s', 'bare', 'https://docs.test/'])
  assert.notEqual(bare.code, 0)

  const w = await cli(['new', '-s', 'work', 'https://work.test/'])
  assert.equal(w.code, 0, w.out)
  const ok = await cli(['eval', '-s', 'work', 'document.title'])
  assert.equal(ok.code, 0, ok.out)
})

test('a missing or broken list refuses everything', async (t) => {
  const empty = mkdtempSync('/tmp/ba-allow-none-')
  t.after(() => rmSync(empty, { recursive: true, force: true }))
  const e = await ownBroker(t, empty, '/tmp/ba-allow-nh-')
  const none = await cli(['new', '-s', 'x', 'https://work.test/'], e)
  assert.notEqual(none.code, 0)
  assert.match(none.out, /there is no allowlist file for the Chrome in use/)
  writeFileSync(join(empty, 'default.json'), '{ "sites": [ { "site": "work.test", "mode": "write" } ] }')
  const bad = await cli(['new', '-s', 'y', 'https://work.test/'], e)
  assert.notEqual(bad.code, 0)
  assert.match(bad.out, /mode "write": use "read" or "interact"/)
})

test('while the broker enforces a list, a command cannot opt out of it through its own env', async () => {
  // The action check follows the file the broker enforces (broker.json), not this
  // process's BROWSER_AUTOMATION_ALLOWLIST: unset, or pointing elsewhere, the same
  // rules hold.
  const elsewhere = mkdtempSync('/tmp/ba-allow-other-')
  try {
    writeFileSync(join(elsewhere, 'default.json'), JSON.stringify({ sites: [{ site: '*', mode: 'interact' }] }))
    for (const value of ['', elsewhere]) {
      const ev = await cli(['eval', '-s', 'docs', 'document.title'], { BROWSER_AUTOMATION_ALLOWLIST: value })
      assert.notEqual(ev.code, 0, `with BROWSER_AUTOMATION_ALLOWLIST=${JSON.stringify(value)}: ${ev.out}`)
      assert.match(ev.out, /listed as read-only/)
      const g = await cli(['new', '-s', `x${value ? 1 : 0}`, 'https://elsewhere.test/'], { BROWSER_AUTOMATION_ALLOWLIST: value })
      assert.notEqual(g.code, 0, g.out)
    }
  } finally {
    rmSync(elsewhere, { recursive: true, force: true })
  }
})

test('with no allowlist anywhere, nothing is checked', async (t) => {
  const h = mkdtempSync('/tmp/ba-allow-off-')
  const e = { ...env, HOME: h, BROWSER_AUTOMATION_ALLOWLIST: '', FAKE_EVENTS: join(h, 'fake-events.log') }
  const b = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(h, 'profile'), '--log', join(h, 'chrome.log')], { env: e, stdio: 'ignore' })
  t.after(async () => {
    if (b.exitCode === null) await new Promise((r) => { b.once('exit', r); b.kill('SIGKILL') })
    rmSync(h, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  })
  assert.ok(await wait(() => existsSync(join(h, '.browser-automation', 'broker.json'))), 'the unguarded broker never started')
  const r = await cli(['new', '-s', 'free', 'https://elsewhere.test/'], { HOME: h, BROWSER_AUTOMATION_ALLOWLIST: '' })
  assert.equal(r.code, 0, r.out)
  const ev = await cli(['eval', '-s', 'free', '1+1'], { HOME: h, BROWSER_AUTOMATION_ALLOWLIST: '' })
  assert.equal(ev.code, 0, ev.out)
  assert.ok(!readFileSync(e.FAKE_EVENTS, 'utf8').includes('Target.setAutoAttach'), 'an unguarded broker must not attach a guard')
})

test('a tab open before the guard was on, on an unlisted site, is closed', async (t) => {
  // As when Chrome restores a session at startup: the tab loaded before setAutoAttach.
  const h = mkdtempSync('/tmp/ba-allow-restore-')
  const e = { ...env, HOME: h, FAKE_START_URL: 'https://restored.test/', FAKE_EVENTS: join(h, 'fake-events.log') }
  const b = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(h, 'profile'), '--log', join(h, 'chrome.log')], { env: e, stdio: 'ignore' })
  t.after(async () => {
    if (b.exitCode === null) await new Promise((r) => { b.once('exit', r); b.kill('SIGKILL') })
    rmSync(h, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  })
  const log = join(h, '.browser-automation', 'allowlist.log')
  assert.ok(await wait(() => existsSync(log) && readFileSync(log, 'utf8').includes('closed https://restored.test/')), 'the restored tab was not closed')
  // The broker writes its log line, then sends closeTarget; under load the fake
  // has not logged the call yet when the line appears. Wait for it too.
  assert.ok(await wait(() => /method browser Target\.closeTarget/.test(readFileSync(e.FAKE_EVENTS, 'utf8'))), readFileSync(e.FAKE_EVENTS, 'utf8'))
})

test('a relative BROWSER_AUTOMATION_ALLOWLIST is taken from the current directory', async () => {
  const r = await new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, 'new', '-s', 'rel', 'https://work.test/'], { cwd: home, env: { ...env, BROWSER_AUTOMATION_ALLOWLIST: 'allowlist' }, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    child.stdout.on('data', (d) => { out += d })
    child.stderr.on('data', (d) => { out += d })
    child.on('close', (code) => resolve({ code, out }))
  })
  assert.equal(r.code, 0, r.out)
})

test('"*" allows every http(s) site, and an earlier entry still decides first', async (t) => {
  const d = mkdtempSync('/tmp/ba-allow-star-')
  t.after(() => rmSync(d, { recursive: true, force: true }))
  writeFileSync(join(d, 'default.json'), JSON.stringify({ sites: [{ site: 'ro.test', mode: 'read' }, { site: '*', mode: 'interact' }] }))
  const e = await ownBroker(t, d, '/tmp/ba-allow-sh-')
  const any = await cli(['new', '-s', 'star', 'https://anything.test/'], e)
  assert.equal(any.code, 0, any.out)
  const ev = await cli(['eval', '-s', 'star', '1+1'], e)
  assert.equal(ev.code, 0, ev.out)
  const ro = await cli(['new', '-s', 'star-ro', 'https://ro.test/'], e)
  assert.equal(ro.code, 0, ro.out)
  const roEval = await cli(['eval', '-s', 'star-ro', '1+1'], e)
  assert.notEqual(roEval.code, 0)
  assert.match(roEval.out, /listed as read-only/)
})

test('cdp obeys the same site rules: read-only calls on read sites, acting calls only on interact sites', async () => {
  // `cdp` is the supported way in for scripts (no port since 0.7). It must not
  // be a way around the allowlist's acting check, which lives in the commands.
  const docsEval = await cli(['cdp', '-s', 'docs', 'Runtime.evaluate', '{"expression":"1+1"}'])
  assert.notEqual(docsEval.code, 0)
  assert.match(docsEval.out, /cdp Runtime\.evaluate refused: help\.docs\.test is listed as read-only/)
  const docsRead = await cli(['cdp', '-s', 'docs', 'DOM.getDocument'])
  assert.equal(docsRead.code, 0, docsRead.out)
  const workEval = await cli(['cdp', '-s', 'work', 'Runtime.evaluate', '{"expression":"1+1"}'])
  assert.equal(workEval.code, 0, workEval.out)
})

test('cdp --browser allows only a short list while an allowlist is on', async () => {
  const cookies = await cli(['cdp', '--browser', 'Storage.getCookies'])
  assert.notEqual(cookies.code, 0)
  assert.match(cookies.out, /cdp --browser Storage\.getCookies refused/)
  const targets = await cli(['cdp', '--browser', 'Target.getTargets'])
  assert.equal(targets.code, 0, targets.out)
  assert.ok(JSON.parse(targets.out.trim().split('\n').pop()).targetInfos, targets.out)
  const open = await cli(['cdp', '--browser', 'Target.createTarget', '{"url":"https://elsewhere.test/"}'])
  assert.notEqual(open.code, 0)
  assert.match(open.out, /refused to open https:\/\/elsewhere\.test\/: elsewhere\.test is not on the allowlist/)
})

test('cdp refuses page calls that reach past the tab\'s own site, even on an interact site', async () => {
  // From a page session, Network.getAllCookies
  // returns EVERY site's cookies, and Target.* reaches other tabs: the
  // cross-site read --browser refuses, one `cdp -s` away.
  for (const [method, params] of [
    ['Network.getAllCookies', '{}'],
    ['Storage.getCookies', '{}'],
    ['Target.attachToTarget', '{"targetId":"X","flatten":true}'],
    ['Browser.getVersion', '{}'],
    ['Network.getCookies', '{"urls":["https://elsewhere.test/"]}'],
  ]) {
    const r = await cli(['cdp', '-s', 'work', method, params])
    assert.notEqual(r.code, 0, `${method}: ${r.out}`)
    assert.match(r.out, new RegExp(`cdp ${method.replace('.', '\\.')} refused with a site allowlist on`), r.out)
  }
  // The page's own cookies, without naming another site, still work.
  const own = await cli(['cdp', '-s', 'work', 'Network.getCookies'])
  assert.equal(own.code, 0, own.out)
})
