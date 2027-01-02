// `screenshot --viewport`: a phone-sized picture of a page, without raw CDP.
//
// The gap (2026-11-20): a session needed 384x740 @3 screenshots of a signed-out
// page. The CLI had no viewport option, and the raw-CDP route it had used before
// is gone with the debugging port (1.1.0). What is pinned: the device size is
// sent before the capture and cleared after it, so the person's tab keeps its
// own size; a plain screenshot sends no override; bad input fails loudly
// instead of quietly taking a desktop shot.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtempSync, rmSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { startFakeChrome } from './fake-chrome.mjs'

const CLI = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist', 'index.js')

function run(endpoint, argv, home) {
  return new Promise((resolve) => {
    const { BAC_CONTEXT: _c, BAC_SESSION: _s, BROWSER_AUTOMATION_CONTEXT: _a, ...base } = process.env
    const child = spawn(process.execPath, [CLI, ...argv], {
      env: {
        ...base,
        HOME: home,
        NO_COLOR: '1',
        NO_UPDATE_NOTIFIER: '1',
        BROWSER_AUTOMATION_CDP: endpoint,
        BROWSER_AUTOMATION_RENDERER_GRACE: '200',
        BROWSER_AUTOMATION_RENDERER_BUDGET: '400',
        BROWSER_AUTOMATION_NAV_TIMEOUT: '500',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let all = ''
    child.stdout.on('data', (d) => { all += d })
    child.stderr.on('data', (d) => { all += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 30000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, all }) })
  })
}

async function withTab(fn) {
  const chrome = await startFakeChrome()
  const home = mkdtempSync(join(tmpdir(), 'ba-shot-'))
  try {
    const made = await run(chrome.endpoint, ['new', '-s', 'shot'], home)
    assert.equal(made.code, 0, `could not open a tab:\n${made.all}`)
    await fn({ chrome, home, ba: (...argv) => run(chrome.endpoint, argv, home) })
  } finally {
    await chrome.close()
    rmSync(home, { recursive: true, force: true })
  }
}

const calls = (chrome, method) => chrome.stats.pageCalls.filter((c) => c.method === method)

test('screenshot --viewport renders at that size for the capture, then clears it', async () => {
  await withTab(async ({ chrome, home, ba }) => {
    const out = join(home, 'phone.png')
    const r = await ba('screenshot', '-s', 'shot', '--viewport', '384x740@3', '--mobile', '-o', out)
    assert.equal(r.code, 0, r.all)
    assert.ok(existsSync(out), 'the PNG is written')
    const [override] = calls(chrome, 'Emulation.setDeviceMetricsOverride')
    assert.deepEqual(override?.params, { width: 384, height: 740, deviceScaleFactor: 3, mobile: true })
    assert.equal(calls(chrome, 'Emulation.setTouchEmulationEnabled').length, 1, '--mobile turns touch on')
    const order = chrome.stats.pageMethods
    const shot = order.indexOf('Page.captureScreenshot')
    assert.ok(order.indexOf('Emulation.setDeviceMetricsOverride') < shot, 'the size is set before the capture')
    assert.ok(order.lastIndexOf('Emulation.clearDeviceMetricsOverride') > shot, 'and cleared after it, so the tab keeps its own size')
    assert.match(r.all, /384x740@3 mobile/)
  })
})

test('screenshot --viewport without a scale uses 1 and no phone emulation', async () => {
  await withTab(async ({ chrome, ba }) => {
    const r = await ba('screenshot', '-s', 'shot', '--viewport', '1280x800')
    assert.equal(r.code, 0, r.all)
    assert.deepEqual(calls(chrome, 'Emulation.setDeviceMetricsOverride')[0]?.params,
      { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false })
    assert.equal(calls(chrome, 'Emulation.setTouchEmulationEnabled').length, 0)
  })
})

test('screenshot --viewport --reload loads the page again at that size', async () => {
  await withTab(async ({ chrome, ba }) => {
    const r = await ba('screenshot', '-s', 'shot', '--viewport', '390x844@3', '--mobile', '--reload')
    assert.equal(r.code, 0, r.all)
    const order = chrome.stats.pageMethods
    assert.ok(order.indexOf('Emulation.setDeviceMetricsOverride') < order.indexOf('Page.reload'), 'reloaded at the new size')
    assert.ok(order.indexOf('Page.reload') < order.indexOf('Page.captureScreenshot'))
  })
})

test('a plain screenshot sends no size override', async () => {
  await withTab(async ({ chrome, ba }) => {
    const r = await ba('screenshot', '-s', 'shot')
    assert.equal(r.code, 0, r.all)
    assert.equal(calls(chrome, 'Emulation.setDeviceMetricsOverride').length, 0)
  })
})

for (const [argv, why] of [
  [['--viewport', 'phone'], /WIDTHxHEIGHT/],
  [['--viewport', '390x844@9'], /scale is between 0 and 5/],
  [['--mobile'], /--mobile needs --viewport/],
  [['--reload'], /--reload needs --viewport/],
]) {
  test(`screenshot ${argv.join(' ')} is refused, not taken at desktop size`, async () => {
    await withTab(async ({ chrome, ba }) => {
      const r = await ba('screenshot', '-s', 'shot', ...argv)
      assert.notEqual(r.code, 0, r.all)
      assert.match(r.all, why)
      assert.equal(calls(chrome, 'Page.captureScreenshot').length, 0, 'nothing was captured')
    })
  })
}

test('screenshot asks again when Chrome draws no frame for the first request', async () => {
  await withTab(async ({ chrome, home, ba }) => {
    chrome.holdShots(1)
    const out = join(home, 'again.png')
    const t = Date.now()
    const r = await ba('screenshot', '-s', 'shot', '-o', out)
    assert.equal(r.code, 0, r.all)
    assert.ok(existsSync(out))
    assert.equal(calls(chrome, 'Page.captureScreenshot').length, 2)
    assert.ok(Date.now() - t < 10000, 'it must not wait out the 30 s limit')
  })
})

test('a screenshot that is answered is asked for once', async () => {
  await withTab(async ({ chrome, home, ba }) => {
    const r = await ba('screenshot', '-s', 'shot', '-o', join(home, 'once.png'))
    assert.equal(r.code, 0, r.all)
    assert.equal(calls(chrome, 'Page.captureScreenshot').length, 1)
  })
})
