// A tab stuck on the page it has must not need a browser restart.
//
// Found by the long run of 2 Jan 2027: after a site that never answered, every later `goto` of that
// session failed with "Page.enable timed out", and only `launch --restart` helped, which closes every
// other session's tabs too. On real Chrome 159 a new DevTools session's Page.enable waits behind the
// stuck page while Page.navigate and Page.stopLoading get through; fake-chrome.mjs's stick() does the same.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { startFakeChrome } from './fake-chrome.mjs'

const CLI = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist', 'index.js')

async function withSession(fn) {
  const chrome = await startFakeChrome({})
  const home = mkdtempSync(join(tmpdir(), 'ba-home-'))
  const env = { ...process.env, HOME: home, NO_COLOR: '1', NO_UPDATE_NOTIFIER: '1', BROWSER_AUTOMATION_CDP: chrome.endpoint, BROWSER_AUTOMATION_STUCK_AFTER: '300' }
  const run = (...argv) => new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...argv], { env, stdio: ['ignore', 'pipe', 'pipe'] })
    let all = ''
    child.stdout.on('data', (d) => { all += d })
    child.stderr.on('data', (d) => { all += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 60000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, all }) })
  })
  const tabOf = (name) => {
    const d = join(home, '.browser-automation', 'sessions')
    return JSON.parse(readFileSync(join(d, readdirSync(d).find((f) => f.startsWith(name))), 'utf8')).targetId
  }
  try {
    const r = await run('goto', '-s', 'work', 'https://example.com/one')
    assert.equal(r.code, 0, r.all)
    await fn({ chrome, run, tabOf, tab: tabOf('work') })
  } finally {
    await chrome.close()
    rmSync(home, { recursive: true, force: true })
  }
}

test('goto leaves a page that holds every command back, in the same tab', () => withSession(async ({ chrome, run, tabOf, tab }) => {
  chrome.stick(tab, 'pending')
  const r = await run('goto', '-s', 'work', 'https://example.com/two')
  assert.equal(r.code, 0, r.all)
  assert.match(r.all, /navigated/)
  assert.equal(tabOf('work'), tab, 'the session keeps its tab')
  assert.equal(chrome.targetCount(), 1)
}))

test('goto gives the session a new tab when the page cannot be left, and closes the stuck one', () => withSession(async ({ chrome, run, tabOf, tab }) => {
  chrome.stick(tab, 'loop')
  const r = await run('goto', '-s', 'work', 'https://example.com/two')
  assert.equal(r.code, 0, r.all)
  assert.match(r.all, /was stuck/)
  assert.notEqual(tabOf('work'), tab, 'the session has another tab')
  assert.equal(chrome.targetCount(), 1, 'the stuck tab is closed')
}))

test('a stuck tab chosen with -t is never closed: goto says it is stuck', () => withSession(async ({ chrome, run, tab }) => {
  chrome.stick(tab, 'loop')
  const r = await run('goto', '-t', tab, 'https://example.com/two')
  assert.notEqual(r.code, 0, r.all)
  assert.match(r.all, /stuck/)
  assert.equal(chrome.targetCount(), 1)
}))

test('goto to a site that never answers stops loading, so the tab is not left stuck', { timeout: 60000 }, () => withSession(async ({ chrome, run }) => {
  chrome.neverAnswer()
  const r = await run('goto', '-s', 'work', 'https://never.example')
  assert.notEqual(r.code, 0, r.all)
  assert.match(r.all, /did not answer/)
  assert.ok(chrome.stats.pageMethods.includes('Page.stopLoading'), 'loading was stopped')
}))

test('network --nav gets out of a tab still waiting for a site', () => withSession(async ({ chrome, run, tab }) => {
  chrome.stick(tab, 'pending')
  const r = await run('network', '-s', 'work', '--nav', 'https://example.com/two', '--duration', '300')
  assert.equal(r.code, 0, r.all)
}))

test('read on a stuck page says what gets the tab back', { timeout: 60000 }, () => withSession(async ({ chrome, run, tab }) => {
  chrome.stick(tab, 'loop')
  const r = await run('read', '-s', 'work')
  assert.notEqual(r.code, 0, r.all)
  assert.match(r.all, /goto with a page that works/)
}))
