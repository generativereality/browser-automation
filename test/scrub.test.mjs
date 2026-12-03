// Credential scrubbing (core/scrub.ts): what the CLI prints has credential-shaped
// text masked, through the real CLI and broker against the fake pipe Chrome, whose
// `eval` echoes the expression back (`<targetId>:<expression>`).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const CLI = join(here, '..', 'dist', 'index.js')
const FAKE = join(here, 'fake-chrome-pipe.mjs')

const home = mkdtempSync('/tmp/ba-scrub-')
const env = {
  ...process.env,
  HOME: home,
  NO_COLOR: '1',
  BROWSER_AUTOMATION_RENDERER_GRACE: '200',
  BROWSER_AUTOMATION_RENDERER_BUDGET: '400',
}
delete env.BROWSER_AUTOMATION_CDP
delete env.BROWSER_AUTOMATION_ALLOWLIST
delete env.BROWSER_AUTOMATION_SCRUB
delete env.BAC_CONTEXT
const sock = join(home, '.browser-automation', 'cdp.sock')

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

let broker
test.before(async () => {
  broker = spawn(process.execPath, [CLI, 'broker', '--chrome', FAKE, '--profile', join(home, 'profile'), '--log', join(home, 'chrome.log')], { env, stdio: 'ignore' })
  assert.ok(await wait(() => existsSync(sock) && existsSync(join(dirname(sock), 'broker.json'))), 'the broker never opened its socket')
  const r = await cli(['new', '-s', 's'])
  assert.equal(r.code, 0, r.out)
})
test.after(async () => {
  if (broker && broker.exitCode === null) await new Promise((r) => { broker.once('exit', r); broker.kill('SIGKILL') })
  await new Promise((r) => setTimeout(r, 200))
  rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
})

// Built at run time, so this file itself holds no string a secret scanner flags.
const fake = {
  aws: 'AKIA' + 'ABCDEFGHIJKLMNOP',
  github: 'ghp_' + 'a'.repeat(36),
  slack: 'xoxb-' + '1234567890-abcdefghij',
  stripe: 'sk_live_' + 'b'.repeat(24),
  jwt: 'eyJ' + 'hbGciOiJIUzI1NiJ9' + '.eyJ' + 'zdWIiOiIxMjM0NTY3ODkwIn0' + '.' + 'c'.repeat(20),
}

test('credential-shaped text in what a command prints is masked', async () => {
  for (const [kind, value] of Object.entries(fake)) {
    const r = await cli(['eval', '-s', 's', `value ${value} end`])
    assert.equal(r.code, 0, r.out)
    assert.ok(!r.out.includes(value), `${kind} was printed: ${r.out}`)
    assert.match(r.out, /\[redacted: [^\]]+\]/, `${kind}: ${r.out}`)
    assert.match(r.out, /value .* end/, 'the text around it is kept')
  }
})

test('a labelled secret keeps its label, and a bearer token keeps "Bearer"', async () => {
  const pw = await cli(['eval', '-s', 's', 'password: Hunter2Hunter2'])
  assert.match(pw.out, /password: \[redacted: labelled secret\]/)
  const bearer = await cli(['eval', '-s', 's', 'Authorization: Bearer ' + 'd'.repeat(30)])
  assert.match(bearer.out, /Bearer \[redacted: bearer token\]/)
})

test('ordinary text is left alone', async () => {
  const r = await cli(['eval', '-s', 's', 'The password policy needs 12 characters'])
  assert.match(r.out, /The password policy needs 12 characters/)
})

test('BROWSER_AUTOMATION_SCRUB=off prints it as it is', async () => {
  const r = await cli(['eval', '-s', 's', fake.aws], { BROWSER_AUTOMATION_SCRUB: 'off' })
  assert.ok(r.out.includes(fake.aws), r.out)
})
