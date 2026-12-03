// A guarded login context (`context guard <name>`), and per-site screenshots,
// through the real CLI and broker against the fake pipe Chrome.
//
// What has to hold:
//   * a guarded context's Chrome does not start without a site allowlist;
//   * in a guarded context, BROWSER_AUTOMATION_SCRUB=off does not turn masking off;
//   * `screenshot` is refused on a site listed with "screenshot": false, and
//     works on one without it.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const CLI = join(here, '..', 'dist', 'index.js')
const FAKE = join(here, 'fake-chrome-pipe.mjs')

const home = mkdtempSync('/tmp/ba-guard-')
const lists = join(home, 'allowlist')
mkdirSync(lists)
writeFileSync(join(lists, 'work.json'), JSON.stringify({
  sites: [
    { site: 'mail.test', mode: 'interact', screenshot: false, reason: 'mail: read as text, where masking applies' },
    { site: 'work.test', mode: 'interact' },
  ],
}))
const env = {
  ...process.env,
  HOME: home,
  NO_COLOR: '1',
  NO_UPDATE_NOTIFIER: '1',
  BROWSER_AUTOMATION_RENDERER_GRACE: '200',
  BROWSER_AUTOMATION_RENDERER_BUDGET: '400',
  BROWSER_AUTOMATION_ALLOWLIST: lists,
}
for (const k of ['BROWSER_AUTOMATION_CDP', 'BROWSER_AUTOMATION_SCRUB', 'BROWSER_AUTOMATION_CONTEXT', 'BAC_CONTEXT', 'BAC_SESSION']) delete env[k]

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

const brokerArgs = ['broker', '--context', 'work', '--chrome', FAKE, '--profile', join(home, 'work-profile'), '--log', join(home, 'work-chrome.log')]
const state = join(home, '.browser-automation', 'contexts', 'work', 'broker.json')

// A context record as `new --context work` would leave it, written by hand so no Chrome is seeded.
const contexts = join(home, '.browser-automation', 'contexts')
mkdirSync(contexts, { recursive: true })
writeFileSync(join(contexts, 'work.json'), JSON.stringify({ name: 'work', port: 10450, profileDir: join(home, 'work-profile'), createdAt: new Date().toISOString() }))

let broker
test.after(async () => {
  if (broker && broker.exitCode === null) await new Promise((r) => { broker.once('exit', r); broker.kill('SIGKILL') })
  await new Promise((r) => setTimeout(r, 200))
  rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
})

test('context guard marks the context, and context lists it as guarded', async () => {
  const g = await cli(['context', 'guard', 'work'])
  assert.equal(g.code, 0, g.out)
  assert.equal(JSON.parse(readFileSync(join(contexts, 'work.json'), 'utf8')).guarded, true)
  const l = await cli(['context'])
  assert.match(l.out, /work .*guarded/)
})

test('a guarded context does not start without a site allowlist', async () => {
  const r = await cli(brokerArgs, { BROWSER_AUTOMATION_ALLOWLIST: '' })
  assert.notEqual(r.code, 0)
  assert.match(r.out, /context "work" is guarded, so its Chrome starts only with a site allowlist/)
  assert.ok(!existsSync(state), 'a broker started anyway')
})

test('with its allowlist, a guarded context starts', async () => {
  broker = spawn(process.execPath, [CLI, ...brokerArgs], { env, stdio: 'ignore' })
  assert.ok(await wait(() => existsSync(state)), 'the broker for "work" never served')
  const n = await cli(['new', '-s', 'w', '--context', 'work', 'https://work.test/'])
  assert.equal(n.code, 0, n.out)
})

test('in a guarded context, BROWSER_AUTOMATION_SCRUB=off does not turn masking off', async () => {
  const key = 'AKIA' + 'ABCDEFGHIJKLMNOP' // built at run time, so no scanner flags this file
  const r = await cli(['eval', '-s', 'w', `value ${key} end`], { BROWSER_AUTOMATION_SCRUB: 'off' })
  assert.equal(r.code, 0, r.out)
  assert.ok(!r.out.includes(key), `printed unmasked: ${r.out}`)
  assert.match(r.out, /\[redacted: AWS access key\]/)
})

test('screenshot is refused on a site listed with "screenshot": false, and works elsewhere', async () => {
  const ok = await cli(['screenshot', '-s', 'w', '-o', join(home, 'work.png')])
  assert.equal(ok.code, 0, ok.out)
  assert.ok(existsSync(join(home, 'work.png')))

  const m = await cli(['new', '-s', 'm', '--context', 'work', 'https://mail.test/inbox'])
  assert.equal(m.code, 0, m.out)
  const refused = await cli(['screenshot', '-s', 'm', '-o', join(home, 'mail.png')])
  assert.notEqual(refused.code, 0)
  assert.match(refused.out, /screenshot refused: mail\.test is listed with "screenshot": false/)
  assert.ok(!existsSync(join(home, 'mail.png')), 'the screenshot was written anyway')
  const read = await cli(['read', '-s', 'm'])
  assert.equal(read.code, 0, read.out)
})

test('cdp keeps both rules: no Page.captureScreenshot on a "screenshot": false site, password values masked', async () => {
  // `cdp` must not get around what `screenshot` and `eval` enforce.
  const shot = await cli(['cdp', '-s', 'm', 'Page.captureScreenshot'])
  assert.notEqual(shot.code, 0)
  assert.match(shot.out, /screenshot refused: mail\.test is listed with "screenshot": false/)
  const ok = await cli(['cdp', '-s', 'w', 'Page.captureScreenshot'])
  assert.equal(ok.code, 0, ok.out)

  const r = await cli(['cdp', '-s', 'w', 'Runtime.evaluate', JSON.stringify({ expression: 'typed fake-password-1234 here' })])
  assert.equal(r.code, 0, r.out)
  assert.ok(!r.out.includes('fake-password-1234'), `printed unmasked: ${r.out}`)
  assert.match(r.out, /\[redacted: password field\]/)
})

test('a list whose "screenshot" is not true or false refuses everything', async (t) => {
  const d = mkdtempSync('/tmp/ba-guard-bad-')
  t.after(() => rmSync(d, { recursive: true, force: true }))
  writeFileSync(join(d, 'default.json'), JSON.stringify({ sites: [{ site: 'work.test', mode: 'read', screenshot: 'no' }] }))
  const h = mkdtempSync('/tmp/ba-guard-bh-')
  const e = { HOME: h, BROWSER_AUTOMATION_ALLOWLIST: d }
  const b = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(h, 'profile'), '--log', join(h, 'chrome.log')], { env: { ...env, ...e }, stdio: 'ignore' })
  t.after(async () => {
    if (b.exitCode === null) await new Promise((r) => { b.once('exit', r); b.kill('SIGKILL') })
    rmSync(h, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  })
  assert.ok(await wait(() => existsSync(join(h, '.browser-automation', 'broker.json'))), 'the broker never started')
  const n = await cli(['new', '-s', 'x', 'https://work.test/'], e)
  assert.notEqual(n.code, 0)
  assert.match(n.out, /has screenshot "no": use true or false/)
})
