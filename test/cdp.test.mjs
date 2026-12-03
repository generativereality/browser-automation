// `cdp METHOD [JSON]`: one CDP call, through the CLI, printed as JSON. With no
// allowlist it passes any call through (as `eval` already does); the allowlist
// cases are in allowlist.test.mjs, against the real broker.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { startFakeChrome } from './fake-chrome.mjs'

const CLI = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist', 'index.js')

function run(endpoint, argv, home) {
  return new Promise((resolve) => {
    const { BAC_CONTEXT: _c, BAC_SESSION: _s, BROWSER_AUTOMATION_CONTEXT: _a, BROWSER_AUTOMATION_ALLOWLIST: _l, ...base } = process.env
    const child = spawn(process.execPath, [CLI, ...argv], {
      env: { ...base, HOME: home, NO_COLOR: '1', NO_UPDATE_NOTIFIER: '1', BROWSER_AUTOMATION_CDP: endpoint,
        BROWSER_AUTOMATION_RENDERER_GRACE: '200', BROWSER_AUTOMATION_RENDERER_BUDGET: '400' },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let out = '', err = ''
    child.stdout.on('data', (d) => { out += d })
    child.stderr.on('data', (d) => { err += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 30000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, out, err, all: out + err }) })
  })
}

async function withTab(fn) {
  const chrome = await startFakeChrome()
  const home = mkdtempSync(join(tmpdir(), 'ba-cdp-'))
  try {
    const made = await run(chrome.endpoint, ['new', '-s', 'c'], home)
    assert.equal(made.code, 0, made.all)
    await fn({ chrome, ba: (...argv) => run(chrome.endpoint, argv, home) })
  } finally {
    await chrome.close()
    rmSync(home, { recursive: true, force: true })
  }
}

test('cdp sends the method and params to the tab and prints the result as JSON', async () => {
  await withTab(async ({ chrome, ba }) => {
    const r = await ba('cdp', '-s', 'c', 'Runtime.evaluate', '{"expression":"1+1","returnByValue":true}')
    assert.equal(r.code, 0, r.all)
    assert.deepEqual(JSON.parse(r.out), { result: { type: 'number', value: 2 } })
    const call = chrome.stats.pageCalls.find((c) => c.method === 'Runtime.evaluate' && c.params.expression === '1+1')
    assert.ok(call, 'the call reached the page with its params')
  })
})

test('cdp --browser sends to the browser target', async () => {
  await withTab(async ({ ba }) => {
    const r = await ba('cdp', '--browser', 'Target.getTargets')
    assert.equal(r.code, 0, r.all)
    assert.ok(Array.isArray(JSON.parse(r.out).targetInfos), r.out)
  })
})

for (const [argv, why] of [
  [['cdp', '-s', 'c'], /A CDP method is required/],
  [['cdp', '-s', 'c', 'evaluate'], /as Domain\.method/],
  [['cdp', '-s', 'c', 'Runtime.evaluate', '{nope'], /the params are not JSON/],
  [['cdp', '-s', 'c', 'Runtime.evaluate', '[1,2]'], /must be a JSON object/],
]) {
  test(`${argv.slice(3).join(' ') || 'no method'}: refused before anything is sent`, async () => {
    await withTab(async ({ chrome, ba }) => {
      const before = chrome.stats.pageCalls.length
      const r = await ba(...argv)
      assert.equal(r.code, 1, r.all)
      assert.match(r.all, why)
      assert.equal(chrome.stats.pageCalls.length, before, 'nothing reached the page')
    })
  })
}
