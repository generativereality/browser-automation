// The single-file executable (scripts/build-binaries.sh, `bun build --compile`).
//
// What breaks in one file and nowhere else: the CLI starts itself again — the
// broker behind `launch`, and `launch --context` behind `new`/`goto` — and from
// npm it does that as `node <script> …`. Inside a compiled binary there is no
// script; argv[1] names a file that exists only inside the binary. And the
// launch script, read from beside the package under npm, has to come out of the
// binary itself.
//
// Uses BA_BINARY, or dist-bin/browser-automation-<platform>-<arch>, building it
// with bun when it is missing. Skipped when neither the binary nor bun is there,
// so a plain Node CI still passes. Chrome is the fake pipe Chrome.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const pkg = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))
const FAKE = join(root, 'test', 'fake-chrome-pipe.mjs')
const target = `${process.platform === 'win32' ? 'windows' : process.platform}-${process.arch}`

function findBinary() {
  if (process.env.BA_BINARY) return process.env.BA_BINARY
  const bin = join(root, 'dist-bin', `browser-automation-${target}${process.platform === 'win32' ? '.exe' : ''}`)
  if (existsSync(bin)) return bin
  if (spawnSync('bun', ['--version']).status !== 0) return null
  const r = spawnSync('bash', [join(root, 'scripts', 'build-binaries.sh'), target], { cwd: root, stdio: 'ignore' })
  return r.status === 0 && existsSync(bin) ? bin : null
}

const BIN = findBinary()
const skip = BIN ? false : 'no single-file binary, and no bun to build one'
// A port nothing real uses, so this can never meet a real browser.
const PORT = String(40000 + ((process.pid + 7) % 20000))

function setup() {
  // Under /tmp, not os.tmpdir(): the broker's socket lives in here, and a Unix
  // socket path is capped at ~104 bytes on macOS, where $TMPDIR is long.
  const home = mkdtempSync(process.platform === 'win32' ? join(tmpdir(), 'ba-bin-') : '/tmp/ba-bin-')
  const { BAC_CONTEXT: _c, BAC_SESSION: _s, BROWSER_AUTOMATION_CONTEXT: _a, BROWSER_AUTOMATION_CDP: _p, BROWSER_AUTOMATION_PROFILE: _f, ...base } = process.env
  const env = { ...base, HOME: home, USERPROFILE: home, NO_COLOR: '1', BROWSER_AUTOMATION_PORT: PORT, BROWSER_AUTOMATION_CHROME: FAKE }
  return { home, env }
}

function ba(env, ...argv) {
  return new Promise((resolve) => {
    const child = spawn(BIN, argv, { env, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    child.stdout.on('data', (d) => { out += d })
    child.stderr.on('data', (d) => { out += d })
    const killer = setTimeout(() => child.kill('SIGKILL'), 60000)
    child.on('close', (code) => { clearTimeout(killer); resolve({ code, out }) })
  })
}

function brokerPid(stateFile) {
  try { return JSON.parse(readFileSync(stateFile, 'utf8')).brokerPid } catch { return undefined }
}

async function stop(stateFile) {
  const pid = brokerPid(stateFile)
  if (!pid) return
  try { process.kill(pid, 'SIGTERM') } catch {}
  for (let i = 0; i < 100 && existsSync(stateFile); i++) await new Promise((r) => setTimeout(r, 50))
  try { process.kill(pid, 'SIGKILL') } catch {}
}

// The command line of a process, where `ps` can say (not on Windows).
function commandLine(pid) {
  const r = spawnSync('ps', ['-o', 'command=', '-p', String(pid)], { encoding: 'utf8' })
  return r.status === 0 ? r.stdout.trim() : null
}

test('the binary answers --version and --help without Node beside it', { skip }, async () => {
  const v = await ba(process.env, '--version')
  assert.equal(v.code, 0, v.out)
  assert.equal(v.out.trim(), pkg.version)
  const h = await ba(process.env, '--help')
  assert.equal(h.code, 0, h.out)
  assert.match(h.out, /launch/)
  assert.match(h.out, /doctor/)
})

test('launch starts the broker as the binary itself, and the tab works through it', { skip }, async () => {
  const { home, env } = setup()
  const state = join(home, '.browser-automation', 'broker.json')
  try {
    const r = await ba(env, 'launch')
    assert.equal(r.code, 0, r.out)
    assert.match(r.out, /Chrome launched on the pipe/)
    const pid = brokerPid(state)
    assert.ok(pid, 'no broker state was written')
    const cmd = commandLine(pid)
    if (cmd !== null) assert.ok(cmd.startsWith(`${BIN} broker `), `the broker is not the binary itself: ${cmd}`)

    const n = await ba(env, 'new', '-s', 'bin-test', 'about:blank')
    assert.equal(n.code, 0, n.out)
    const l = await ba(env, 'list')
    assert.equal(l.code, 0, l.out)
    assert.match(l.out, /bin-test/)
  } finally {
    await stop(state)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('a context\'s Chrome is started by the binary running `launch --context` on itself', { skip }, async () => {
  const { home, env } = setup()
  const profileDir = join(home, '.browser-automation', 'contexts', 'work', 'chrome-profile')
  mkdirSync(profileDir, { recursive: true })
  writeFileSync(join(home, '.browser-automation', 'contexts', 'work.json'),
    JSON.stringify({ name: 'work', port: 10400, profileDir, createdAt: new Date().toISOString(), color: 'blue' }))
  const state = join(home, '.browser-automation', 'contexts', 'work', 'broker.json')
  try {
    const r = await ba(env, 'new', '-s', 'bin-ctx', '--context', 'work', 'about:blank')
    assert.equal(r.code, 0, r.out)
    assert.match(r.out, /in context "work"/)
    assert.ok(brokerPid(state), 'the context\'s broker never started')
  } finally {
    await stop(state)
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

test('the launch script comes out of the binary, not from beside it', { skip: skip || (process.platform === 'win32' && 'the launch script is POSIX-only') }, async () => {
  const { home, env } = setup()
  try {
    // The port path (BROWSER_AUTOMATION_CDP) runs scripts/launch-chrome.sh. Nothing listens there.
    // A named profile: on a machine with no Chrome installed (CI) the script cannot work one out.
    const r = await ba({ ...env, BROWSER_AUTOMATION_CDP: `http://127.0.0.1:${PORT}`, BROWSER_AUTOMATION_PROFILE: join(home, 'profile') },'launch', '--status')
    assert.equal(r.code, 1, r.out)
    assert.match(r.out, /NOT running/)
    assert.doesNotMatch(r.out, /launch-chrome\.sh not found/)
    const dir = join(home, '.browser-automation', 'bin-assets')
    const files = readdirSync(dir)
    assert.equal(files.length, 1)
    assert.match(files[0], /-launch-chrome\.sh$/)
    assert.equal(readFileSync(join(dir, files[0]), 'utf8'), readFileSync(join(root, 'scripts', 'launch-chrome.sh'), 'utf8'))
  } finally {
    rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})
