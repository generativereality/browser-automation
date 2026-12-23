// Tidying in passing, and the look inside a page before closing it (2026-12-23).
//
// 75 of the 122 tabs on the maintainer's Mac belonged to agents that had ended,
// and two of the tabs `gc --unused` would have closed held a filled-in order and
// a half-written form. So: nothing typed is ever closed, idle tabs rest until
// their next command, and `new`/`goto` do it in passing, once an hour.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { startFakeChrome } from './fake-chrome.mjs'

const CLI = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist', 'index.js')
const BASE = Object.fromEntries(Object.entries(process.env).filter(([k]) =>
  !/^(BAC_|CLAUDE_CODE_SESSION_ID$|CLAUDE_PID$|BROWSER_AUTOMATION_|CHROME$|RT_CHROME_BINARY$)/.test(k)))

function run(endpoint, home, argv, env = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...argv], {
      env: { ...BASE, ...env, HOME: home, NO_COLOR: '1', NO_UPDATE_NOTIFIER: '1', BROWSER_AUTOMATION_CDP: endpoint },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let all = ''
    child.stdout.on('data', (d) => { all += d })
    child.stderr.on('data', (d) => { all += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 30000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, all }) })
  })
}
const deadPid = () => spawnSync(process.execPath, ['-e', 'process.stdout.write(String(process.pid))'], { encoding: 'utf8' }).stdout.trim()
const urls = async (chrome) => (await (await fetch(`${chrome.endpoint}/json/list`)).json()).map((x) => x.url).sort()
const idOf = async (chrome, url) => (await (await fetch(`${chrome.endpoint}/json/list`)).json()).find((x) => x.url === url).id

const ENDED = { BAC_OWNER: 'gone', BAC_OWNER_PID: deadPid(), BAC_TIDY: 'off' }
const ME = { BAC_OWNER: 'me', BAC_OWNER_PID: String(process.pid) }

async function setup(t, opts = {}) {
  const chrome = await startFakeChrome(opts)
  t.after(() => chrome.close())
  const home = mkdtempSync(join(tmpdir(), 'ba-tidy-'))
  t.after(() => rmSync(home, { recursive: true, force: true }))
  return { chrome, home, cli: (argv, env) => run(chrome.endpoint, home, argv, env) }
}

test('gc --unused asks about a tab with something typed in it, or showing in a window, and closes the rest', async (t) => {
  const { chrome, home, cli } = await setup(t, { typedIn: ['order'], showing: ['front'] })
  for (const n of ['order', 'front', 'plain']) await cli(['new', '-s', n, `https://${n}.test/`], ENDED)
  const r = await cli(['gc', '--unused', '--idle', '0m'])
  assert.equal(r.code, 0, r.all)
  assert.match(r.all, /order\.test[\s\S]*something is typed or chosen in it/, r.all)
  assert.match(r.all, /showing in a Chrome window/, r.all)
  assert.deepEqual(await urls(chrome), ['https://front.test/', 'https://order.test/'], r.all)
  const log = readFileSync(join(home, '.browser-automation', 'closed-tabs.jsonl'), 'utf8').trim().split('\n').map((l) => JSON.parse(l))
  assert.deepEqual(log.map((x) => [x.url, x.session]), [['https://plain.test/', 'plain']])
})

test('a tab that does not answer the look is asked about, never closed', async (t) => {
  const { chrome, home, cli } = await setup(t)
  await cli(['new', '-s', 'mute', 'https://mute.test/'], ENDED)
  const silent = await startFakeChrome({ rendererAnswers: false, userTabs: ['mute'] })
  t.after(() => silent.close())
  // The same record, now for a tab of a browser whose pages are silent.
  const dir = join(home, '.browser-automation', 'tabs')
  const rec = JSON.parse(readFileSync(join(dir, readdirSync(dir)[0]), 'utf8'))
  const id = await idOf(silent, 'https://example.test/mute')
  writeFileSync(join(dir, `${id}.json`), JSON.stringify({ ...rec, targetId: id }))
  const r = await run(silent.endpoint, home, ['gc', '--unused', '--idle', '0m'])
  assert.match(r.all, /could not look inside it/, r.all)
  assert.equal((await urls(silent)).length, 1, 'closed a tab it could not look inside')
  assert.equal((await urls(chrome)).length, 1)
})

test('a tab raised for the person is asked about', async (t) => {
  const { chrome, cli } = await setup(t)
  await cli(['new', '-s', 'shown', 'https://shown.test/'], ENDED)
  await cli(['focus', '-s', 'shown', '--raise'], ENDED)
  const r = await cli(['gc', '--unused', '--idle', '0m'])
  assert.match(r.all, /brought to the front for the person/, r.all)
  assert.equal((await urls(chrome)).length, 1)
})

test('in passing, idle tabs rest and nothing is closed; the next command wakes the tab first', async (t) => {
  const { chrome, cli } = await setup(t, { showing: ['front'] })
  await cli(['new', '-s', 'left', 'https://left.test/'], ENDED)
  await cli(['new', '-s', 'front', 'https://front.test/'], ENDED)
  await cli(['new', '-s', 'mine', 'https://mine.test/'], { ...ME, BAC_TIDY: 'off' })
  const r = await cli(['goto', '-s', 'now', 'https://now.test/'], { ...ME, BAC_TIDY_IDLE: '0m' })
  assert.equal(r.code, 0, r.all)
  assert.match(r.all, /2 idle tab\(s\) now rest/, r.all)
  assert.equal((await urls(chrome)).length, 4, 'closed a tab without BAC_TIDY=close')
  const [left, mine] = [await idOf(chrome, 'https://left.test/'), await idOf(chrome, 'https://mine.test/')]
  assert.deepEqual([...chrome.stats.frozen].sort(), [left, mine].sort(), 'the wrong tabs rest')

  chrome.stats.pageMethods.length = 0
  await cli(['eval', '-s', 'mine', '1+1'], ME)
  assert.deepEqual(chrome.stats.pageMethods.slice(0, 2), ['Page.setWebLifecycleState', 'Runtime.evaluate'], 'used before it was woken')
  await cli(['goto', '-s', 'left', 'https://left.test/2'], { ...ME, BAC_TIDY: 'off' })
  assert.equal(chrome.stats.frozen.size, 0, 'goto did not wake the tab')
})

test('BAC_TIDY=close closes what gc --unused would, once an hour, and says so', async (t) => {
  const { chrome, home, cli } = await setup(t, { typedIn: ['order'] })
  for (const n of ['a', 'order']) await cli(['new', '-s', n, `https://${n}.test/`], ENDED)
  await cli(['new', '-s', 'page', 'file:///tmp/review.html'], ENDED)
  await cli(['new', '-s', 'mine', 'https://mine.test/'], { ...ME, BAC_TIDY: 'off' })
  const close = { ...ME, BAC_TIDY: 'close', BAC_TIDY_IDLE: '0m' }
  const r = await cli(['new', '-s', 'now', 'https://now.test/'], close)
  assert.match(r.all, /closed 1 tab\(s\) left by agents that have ended \(a\.test;/, r.all)
  assert.deepEqual(await urls(chrome), ['file:///tmp/review.html', 'https://mine.test/', 'https://now.test/', 'https://order.test/'])

  await cli(['new', '-s', 'b', 'https://b.test/'], ENDED)
  const again = await cli(['new', '-s', 'now2', 'https://now2.test/'], close)
  assert.doesNotMatch(again.all, /Tidied/, 'ran twice within the hour')
  const later = await cli(['new', '-s', 'now3', 'https://now3.test/'], { ...close, BAC_TIDY_EVERY: '0m' })
  assert.match(later.all, /closed 1 tab\(s\)[^\n]*b\.test/, later.all)
  assert.ok(existsSync(join(home, '.browser-automation', 'closed-tabs.jsonl')))
})

test('by default an ended agent\'s tab is not closed before it has been idle for long', async (t) => {
  const { chrome, cli } = await setup(t)
  await cli(['new', '-s', 'a', 'https://a.test/'], ENDED)
  const r = await cli(['new', '-s', 'now', 'https://now.test/'], { ...ME, BAC_TIDY: 'close' })
  assert.doesNotMatch(r.all, /Tidied/, r.all)
  assert.equal((await urls(chrome)).length, 2)
})

test('a tab an older copy of the CLI drives is never put to rest: that copy would not wake it', async (t) => {
  const { chrome, home, cli } = await setup(t)
  await cli(['new', '-s', 'old', 'https://old.test/'], ENDED)
  const dir = join(home, '.browser-automation', 'tabs')
  const f = join(dir, readdirSync(dir)[0])
  writeFileSync(f, JSON.stringify({ ...JSON.parse(readFileSync(f, 'utf8')), lastUsedAt: new Date(Date.now() - 60e3).toISOString() }))
  const r = await cli(['new', '-s', 'now', 'https://now.test/'], { ...ME, BAC_TIDY_IDLE: '0m' })
  assert.doesNotMatch(r.all, /rest until/, r.all)
  assert.equal(chrome.stats.frozen.size, 0)
})

test('the Rust build looks inside a page with exactly the same script', (t) => {
  const root = join(dirname(fileURLToPath(import.meta.url)), '..')
  const rs = join(root, 'rust', 'src', 'look.js')
  if (!existsSync(rs)) return t.skip('not in the repository')
  const ts = /LOOK_JS = `([\s\S]*?)`\n/.exec(readFileSync(join(root, 'src', 'core', 'tidy.ts'), 'utf8'))[1]
  assert.equal(readFileSync(rs, 'utf8').trim(), ts.trim())
})
