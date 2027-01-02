// Windows on the PORT: only with BROWSER_AUTOMATION_CDP set, since 0.7.0 (the
// default is the pipe, core/launch-pipe.ts), and to find and quit this user's
// Chrome from before the move, which is still listening on its port.
//
// `launch` on Windows: the same contract as scripts/launch-chrome.sh on macOS and
// Linux, implemented here because that script is POSIX through and through
// (open(1), pgrep, pkill, nohup) and under Git Bash it stopped at its OS check:
// "unsupported OS MINGW64_NT ARM64" (Mind My Money 0.1.0 on Windows, 2026-09-30),
// so agents started Chrome by hand. A TypeScript path needs nothing but Node,
// which the CLI already requires — no Git Bash, no bash at all.
//
// The contract, per the script:
//   * one Chrome per user on the CDP port, with the persistent profile;
//   * idempotent: a Chrome of OURS already serving the port is "already running";
//   * a Chrome on the port that is NOT ours is refused, never driven — it would
//     act in another account's browser;
//   * --restart quits ours cleanly (the profile holds the logins), then relaunches;
//   * --status answers only "is anything serving this port".
//
// "Ours" on Windows = a chrome.exe OWNED BY THIS ACCOUNT whose command line
// carries our --remote-debugging-port and no --type=. Owner, not just port: an
// administrator sees every user's command lines. And owner, not logon session:
// the same person over SSH (session 0) was told their own desktop Chrome was
// "another user's", and to quit it (issue #24, 2026-10-05). Only `--show` asks
// about the session (core/windows-foreground.ts), where the foreground window
// makes that the right question.

import { execFileSync, spawn } from 'node:child_process'
import { mkdirSync, openSync, renameSync, statSync } from 'node:fs'
import { connect } from 'node:net'
import { dirname } from 'node:path'
import { STARTUP_ARG } from './broker.js'
import { closeBrowser } from './cdp.js'
import { chromeExecutable } from './chrome-path.js'

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

/** chrome.exe — decided in one place for every platform (core/chrome-path.ts). */
export function windowsChromeExe(): string | null {
  return chromeExecutable().path
}

/** Is anything answering CDP on this port? (The script's `is_up`.) */
export async function cdpUp(port: number): Promise<boolean> {
  try {
    const r = await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(2000) })
    return r.ok
  } catch {
    return false
  }
}

/** Does anything accept a connection on this port? Only a refusal says no. */
function listening(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const s = connect({ host: '127.0.0.1', port })
    const end = (v: boolean) => { s.destroy(); resolve(v) }
    s.setTimeout(5000, () => end(true))
    s.once('connect', () => end(true))
    s.once('error', (e: NodeJS.ErrnoException) => end(e.code !== 'ECONNREFUSED'))
  })
}

/**
 * Does a browser hold this port, also one too busy to answer within cdpUp's two seconds? Free means
 * that a connection is refused, which can take Windows about two seconds: hence the five. Reading a slow answer as "free" started a second
 * Chrome that could not have the port, and then took ANOTHER account's browser for it (CI, 2 Jan 2027).
 */
export async function portTaken(port: number): Promise<boolean> {
  const end = Date.now() + 20000
  for (;;) {
    if (!(await listening(port))) return false
    if ((await cdpUp(port)) || Date.now() >= end) return true
    await sleep(250)
  }
}

/**
 * pid of OUR automation Chrome's browser process on this port, or 0.
 *
 * PowerShell for the command lines: Node cannot read another process's command
 * line on Windows, and `wmic` is gone from Windows 11 25H2.
 */
export function ourChromePid(port: number): number {
  return ourChromeProcess(port)?.pid ?? 0
}

/**
 * OUR Chrome's browser process on this port, with the profile it was started
 * on, or null. The command line comes back base64'd, so a profile path with
 * spaces or non-ASCII characters survives the console's code page.
 */
export function ourChromeProcess(port: number): { pid: number; profile: string | null } | null {
  const script = ourChromeScript(port)
  try {
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', Buffer.from(script, 'utf16le').toString('base64')], {
      encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], timeout: 20000, windowsHide: true,
    })
    const m = /^BA-PID (\d+)(?: (\S+))?\s*$/m.exec(out)
    const pid = Number(m?.[1] ?? 0)
    if (!pid) return null
    const cmd = m?.[2] ? Buffer.from(m[2], 'base64').toString('utf8') : ''
    return { pid, profile: userDataDir(cmd) }
  } catch {
    return null
  }
}

/** The PowerShell that finds it. Exported so the test can read it (and CI can run it). */
export function ourChromeScript(port: number): string {
  return [
    "$ProgressPreference = 'SilentlyContinue'",
    // The port must END there: '=9223' must not match '=92230'.
    `$re = '--remote-debugging-port=${port}(\\s|"|$)'`,
    // SIDs, never names: over SSH $env:USERDOMAIN reads WORKGROUP while the
    // process belongs to MACHINE\\user. An owner that cannot be read is not us.
    '$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value',
    "$b = Get-CimInstance Win32_Process -Filter \"Name = 'chrome.exe' OR Name = 'msedge.exe'\" |",
    "  Where-Object { $_.CommandLine -and $_.CommandLine -match $re -and $_.CommandLine -notmatch '--type=' } |",
    '  Where-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid -eq $me } |',
    '  Select-Object -First 1',
    "if ($b) { Write-Output ('BA-PID ' + [int]$b.ProcessId + ' ' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($b.CommandLine))) } else { Write-Output 'BA-PID 0' }",
  ].join('\n')
}

/** --user-data-dir from a Windows command line, quoted ("--user-data-dir=C:\a b") or not. Pure. */
export function userDataDir(cmd: string): string | null {
  const quoted = /"--user-data-dir=([^"]+)"/.exec(cmd) ?? /--user-data-dir="([^"]+)"/.exec(cmd)
  if (quoted) return quoted[1]
  return /--user-data-dir=(\S+)/.exec(cmd)?.[1] ?? null
}

/**
 * Quit OUR Chrome on this port, from before the move to the pipe, through the
 * PORT (never closeBrowser(), which would address the pipe browser), and wait
 * for it to exit. taskkill only if it will not go.
 */
export async function stopPortChrome(port: number, quit: () => Promise<void>, say: (s: string) => void): Promise<void> {
  const pid = ourChromePid(port)
  if (!pid) return
  await quit().catch(() => {})
  for (let i = 0; i < 60 && alive(pid); i++) await sleep(250)
  if (alive(pid)) {
    say(`Chrome (pid ${pid}) did not exit within 15s of being asked to quit; ending it.`)
    try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }) } catch { /* reported below */ }
    for (let i = 0; i < 20 && alive(pid); i++) await sleep(250)
  }
  if (alive(pid)) throw new Error(`Chrome on :${port} (pid ${pid}) would not exit. Not starting another on its profile.`)
}

function alive(pid: number): boolean {
  try { process.kill(pid, 0); return true } catch { return false }
}

/**
 * Quit OUR Chrome on this port and wait until it has really exited.
 *
 * CDP Browser.close first — Chrome's own quit, which flushes the profile that
 * holds the logins. On Windows the process does exit after it (unlike macOS,
 * where it lingers windowless). taskkill /F only if it will not go.
 */
export async function stopOurChrome(port: number, say: (s: string) => void): Promise<'stopped' | 'none' | 'not-ours'> {
  const pid = ourChromePid(port)
  if (!pid) return (await portTaken(port)) ? 'not-ours' : 'none'
  await closeBrowser().catch(() => {})
  for (let i = 0; i < 40 && alive(pid); i++) await sleep(250)
  if (alive(pid)) {
    say(`Chrome (pid ${pid}) did not exit within 10s of being asked to quit; ending it.`)
    try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }) } catch { /* reported below */ }
    for (let i = 0; i < 20 && alive(pid); i++) await sleep(250)
  }
  if (alive(pid)) throw new Error(`Chrome on :${port} (pid ${pid}) would not exit. Not relaunching on top of it.`)
  // Chrome releases the port a beat after the process is gone; relaunching into
  // that window gives a browser that cannot bind CDP.
  for (let i = 0; i < 20 && (await cdpUp(port)); i++) await sleep(250)
  return 'stopped'
}

export type StartResult =
  | { outcome: 'already-running' }
  | { outcome: 'launched'; seconds: number }
  | { outcome: 'not-ours' }
  | { outcome: 'no-chrome' }
  | { outcome: 'timeout'; log: string }

/** Start the automation Chrome unless ours is already serving the port. */
export async function startChrome(port: number, profile: string, log: string): Promise<StartResult> {
  if (await portTaken(port)) return ourChromePid(port) ? { outcome: 'already-running' } : { outcome: 'not-ours' }
  const exe = windowsChromeExe()
  if (!exe) return { outcome: 'no-chrome' }

  mkdirSync(profile, { recursive: true })
  mkdirSync(dirname(log), { recursive: true })
  // Keep the previous browser's log: after a restart it is the one with the
  // reason in it (same as the script's chrome-<port>.log.prev).
  try { if (statSync(log).size > 0) renameSync(log, `${log}.prev`) } catch { /* no previous log */ }
  const fd = openSync(log, 'a')

  // Detached + unref: Chrome must outlive this CLI process (every command is a
  // fresh, short-lived process). Not windowsHide — this is the headed browser
  // a person is meant to be able to see.
  const child = spawn(exe, [
    `--remote-debugging-port=${port}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-timer-throttling', // background tabs: see chromeArgs in core/broker.ts
    '--disable-renderer-backgrounding',
    STARTUP_ARG, // no window until the first tab: core/broker.ts
  ], { detached: true, stdio: ['ignore', fd, fd] })
  child.unref()

  const started = Date.now()
  // A cold start against a long-lived profile took 10-16s on macOS; same budget.
  for (let i = 0; i < 240; i++) {
    if (await cdpUp(port)) return { outcome: 'launched', seconds: Math.round((Date.now() - started) / 1000) }
    await sleep(250)
  }
  return { outcome: 'timeout', log }
}
