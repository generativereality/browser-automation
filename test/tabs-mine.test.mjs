// "Close the tabs you opened, never one you found" (2026-12-21).
//
// The shared automation Chrome on the maintainer's Mac had 42 tabs and 65
// renderers open, most of them pages sessions opened and never closed. A blind
// cleanup was ruled out — a tab an agent did not open may be the person's own,
// or one that was open before the session and that it only used. So the CLI
// records which agent opened each tab, `list --mine` / `close --mine` act on
// exactly those, and `gc --unused` closes only what it can vouch for and lists
// the rest for the agent to ask about.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync, readdirSync, unlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { startFakeChrome } from './fake-chrome.mjs'

const CLI = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist', 'index.js')

// The suite itself may run inside an agent: none of its identity may leak in.
const BASE = Object.fromEntries(Object.entries(process.env).filter(([k]) =>
  !/^(BAC_|CLAUDE_CODE_SESSION_ID$|CLAUDE_PID$|BROWSER_AUTOMATION_|CHROME$|RT_CHROME_BINARY$)/.test(k)))

function run(endpoint, home, argv, agent = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...argv], {
      env: { ...BASE, ...agent, HOME: home, NO_COLOR: '1', NO_UPDATE_NOTIFIER: '1', BROWSER_AUTOMATION_CDP: endpoint },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let all = ''
    child.stdout.on('data', (d) => { all += d })
    child.stderr.on('data', (d) => { all += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 30000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, all }) })
  })
}

/** A pid that has certainly ended. */
function deadPid() {
  return spawnSync(process.execPath, ['-e', 'process.stdout.write(String(process.pid))'], { encoding: 'utf8' }).stdout.trim()
}

const open = async (chrome) => (await (await fetch(`${chrome.endpoint}/json/list`)).json())

async function setup(t) {
  const chrome = await startFakeChrome({ rendererAnswers: true })
  t.after(() => chrome.close())
  const home = mkdtempSync(join(tmpdir(), 'ba-mine-'))
  t.after(() => rmSync(home, { recursive: true, force: true }))
  return { chrome, home }
}

const A = { BAC_OWNER: 'agent-a', BAC_OWNER_PID: String(process.pid) }
const B = { BAC_OWNER: 'agent-b', BAC_OWNER_PID: String(process.pid) }

test('list --mine and close --mine act on the tabs this agent opened, and only those', async (t) => {
  const { chrome, home } = await setup(t)
  assert.equal((await run(chrome.endpoint, home, ['new', '-s', 'a1', 'https://a.test/'], A)).code, 0)
  assert.equal((await run(chrome.endpoint, home, ['goto', '-s', 'a2', 'https://a2.test/'], A)).code, 0)
  assert.equal((await run(chrome.endpoint, home, ['new', '-s', 'b1', 'https://b.test/'], B)).code, 0)
  // A tab agent A found open (B's) and used: still not A's to close.
  await run(chrome.endpoint, home, ['read', '-m', 'b.test'], A)
  assert.equal((await open(chrome)).length, 3)

  const mine = await run(chrome.endpoint, home, ['list', '--mine'], A)
  assert.equal(mine.code, 0, mine.all)
  assert.match(mine.all, /tabs you opened \(2\)/, mine.all)
  assert.match(mine.all, /\(a1\)/)
  assert.match(mine.all, /\(a2\)/)
  assert.doesNotMatch(mine.all, /b\.test/, `listed a tab another agent opened:\n${mine.all}`)

  const dry = await run(chrome.endpoint, home, ['close', '--mine', '--dry'], A)
  assert.match(dry.all, /2 tab\(s\) you opened would be closed/, dry.all)
  assert.equal((await open(chrome)).length, 3, '--dry closed something')

  const closed = await run(chrome.endpoint, home, ['close', '--mine'], A)
  assert.equal(closed.code, 0, closed.all)
  const left = await open(chrome)
  assert.deepEqual(left.map((x) => x.url), ['https://b.test/'], `close --mine touched the wrong tabs:\n${closed.all}`)
  assert.doesNotMatch((await run(chrome.endpoint, home, ['list'], A)).all, /\(a1\)|\(a2\)/, 'sessions of closed tabs were kept')
})

test('--mine without an agent identity says how to get one', async (t) => {
  const { chrome, home } = await setup(t)
  const r = await run(chrome.endpoint, home, ['list', '--mine'])
  assert.equal(r.code, 1)
  assert.match(r.all, /BAC_OWNER/)
})

test('gc --unused closes only what it can vouch for, and lists the rest as keep or ask', async (t) => {
  const { chrome, home } = await setup(t)
  const ended = { BAC_OWNER: 'gone', BAC_OWNER_PID: deadPid() }
  await run(chrome.endpoint, home, ['new', '-s', 'ended', 'https://ended.test/'], ended)
  await run(chrome.endpoint, home, ['new', '-s', 'running', 'https://running.test/'], A)
  await run(chrome.endpoint, home, ['new', '-s', 'anon', 'https://anon.test/'])
  await run(chrome.endpoint, home, ['new', '-s', 'byhand', 'https://byhand.test/'], ended)
  // "Opened by hand": a tab with no record of this CLI opening it.
  const byhand = (await open(chrome)).find((x) => x.url === 'https://byhand.test/').id
  for (const f of readdirSync(join(home, '.browser-automation', 'tabs'))) if (f.startsWith(byhand)) unlinkSync(join(home, '.browser-automation', 'tabs', f))

  const dry = await run(chrome.endpoint, home, ['gc', '--unused', '--idle', '0m', '--dry'])
  assert.equal(dry.code, 0, dry.all)
  assert.match(dry.all, /# would close \(1\)[\s\S]*ended\.test/, dry.all)
  assert.match(dry.all, /# ask \(2\)[\s\S]*(anon|byhand)\.test[\s\S]*(anon|byhand)\.test/, dry.all)
  assert.match(dry.all, /# keep \(1\)[\s\S]*running\.test/, dry.all)
  assert.equal((await open(chrome)).length, 4, '--dry closed something')

  // An idle window nobody has passed yet keeps the ended agent's tab too.
  const fresh = await run(chrome.endpoint, home, ['gc', '--unused', '--dry'])
  assert.match(fresh.all, /0 tab\(s\) would be closed/, fresh.all)

  const r = await run(chrome.endpoint, home, ['gc', '--unused', '--idle', '0m'])
  assert.equal(r.code, 0, r.all)
  const urls = (await open(chrome)).map((x) => x.url).sort()
  assert.deepEqual(urls, ['https://anon.test/', 'https://byhand.test/', 'https://running.test/'], r.all)
})
