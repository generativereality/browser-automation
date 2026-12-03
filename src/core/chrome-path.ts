// Which Chrome binary `launch` starts — the one place that decides, as cdpPort()
// decides the port and resolveProfile() the profile. `launch` passes the answer
// to scripts/launch-chrome.sh with --chrome; the script keeps the same order
// only so a person running it by hand gets the same Chrome.
//
// Why it exists: Mind My Money's first run installs Chrome itself when it is
// missing, into /Applications when that is writable and otherwise into
// ~/Applications (an account that cannot write /Applications). The script
// hardcoded /Applications/Google Chrome.app and overwrote $CHROME, so a Chrome in
// ~/Applications could not be launched at all (2026-10-05).
//
// Order: an explicit BROWSER_AUTOMATION_CHROME or CHROME that points at an
// executable; then the platform's installs — macOS /Applications then
// ~/Applications; Windows Program Files, Program Files (x86), then the per-user
// %LOCALAPPDATA% install; Linux google-chrome / google-chrome-stable / chromium
// on PATH. An explicit path that is not executable is reported and skipped,
// never handed to `open` or spawn as if it were a browser.
//
// **Then Microsoft Edge, when no Chrome is installed and BROWSER_AUTOMATION_EDGE=1.**
// Edge is Chromium: it takes the same flags, `--remote-debugging-pipe` included,
// so it runs behind the same broker with no port. A stock Windows laptop often has
// Edge and no Chrome; with the CLI unable to start anything there, people fall back
// to launchers that put the browser on an unauthenticated debugging port. Chrome
// first, because that is what every existing profile was made with.
//
// Opt-in, not automatic: on a managed Windows laptop Edge may sign itself in to the
// Windows account, even in a new profile, which a person driving an agent may not
// expect. So Edge starts only when asked for. Without the opt-in, a found Edge is reported
// (`edgeFound`) so the "not found" message can say how to use it.

import { accessSync, constants, statSync } from 'node:fs'
import { homedir } from 'node:os'
import { delimiter, join } from 'node:path'

export interface ChromeChoice {
  /** The executable, or null when none was found. */
  path: string | null
  /** Where it came from, for doctor and error messages. */
  source: string
  /** An explicit override that was set but unusable — worth saying out loud. */
  ignored?: string
  /** Edge, found but not used because BROWSER_AUTOMATION_EDGE=1 is not set. */
  edgeFound?: string
}

/** BROWSER_AUTOMATION_EDGE=1 lets the search fall back to Edge (see the header). */
export function edgeAllowed(): boolean {
  return /^(1|true|yes|on)$/i.test(process.env.BROWSER_AUTOMATION_EDGE ?? '')
}

const isEdge = (c: { source: string }) => /Edge|microsoft-edge/.test(c.source)

function executable(p: string): boolean {
  try {
    if (!statSync(p).isFile()) return false
    if (process.platform === 'win32') return true // no execute bit; a file is enough
    accessSync(p, constants.X_OK)
    return true
  } catch {
    return false
  }
}

const MAC_BINARY = join('Google Chrome.app', 'Contents', 'MacOS', 'Google Chrome')
const MAC_EDGE = join('Microsoft Edge.app', 'Contents', 'MacOS', 'Microsoft Edge')

function platformCandidates(): Array<{ path: string; source: string }> {
  if (process.platform === 'darwin') {
    // Injected by the test suite only: this Mac's real /Applications Chrome
    // would otherwise win every fallback case.
    const system = process.env.BROWSER_AUTOMATION_TEST_SYSTEM_APPS || '/Applications'
    return [
      { path: join(system, MAC_BINARY), source: '/Applications' },
      { path: join(homedir(), 'Applications', MAC_BINARY), source: '~/Applications' },
      { path: join(system, MAC_EDGE), source: '/Applications (Edge)' },
      { path: join(homedir(), 'Applications', MAC_EDGE), source: '~/Applications (Edge)' },
    ]
  }
  if (process.platform === 'win32') {
    const out: Array<{ path: string; source: string }> = []
    const exe = join('Google', 'Chrome', 'Application', 'chrome.exe')
    if (process.env.PROGRAMFILES) out.push({ path: join(process.env.PROGRAMFILES, exe), source: 'Program Files' })
    if (process.env['PROGRAMFILES(X86)']) out.push({ path: join(process.env['PROGRAMFILES(X86)']!, exe), source: 'Program Files (x86)' })
    // The per-user install, which needs no administrator — what Mind My Money's
    // first run installs when it cannot install machine-wide.
    if (process.env.LOCALAPPDATA) out.push({ path: join(process.env.LOCALAPPDATA, exe), source: '%LOCALAPPDATA%' })
    // Edge installs machine-wide, under Program Files (x86) on every current
    // Windows; Program Files is checked too for builds that move it.
    const edge = join('Microsoft', 'Edge', 'Application', 'msedge.exe')
    if (process.env['PROGRAMFILES(X86)']) out.push({ path: join(process.env['PROGRAMFILES(X86)']!, edge), source: 'Program Files (x86) (Edge)' })
    if (process.env.PROGRAMFILES) out.push({ path: join(process.env.PROGRAMFILES, edge), source: 'Program Files (Edge)' })
    return out
  }
  const dirs = (process.env.PATH ?? '').split(delimiter).filter(Boolean)
  return ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'microsoft-edge', 'microsoft-edge-stable']
    .flatMap((name) => dirs.map((d) => ({ path: join(d, name), source: `PATH (${name})` })))
}

export function chromeExecutable(): ChromeChoice {
  let ignored: string | undefined
  for (const name of ['BROWSER_AUTOMATION_CHROME', 'CHROME'] as const) {
    const v = process.env[name]
    if (!v) continue
    if (executable(v)) return { path: v, source: name }
    ignored ??= `${name}=${v} is not an executable file`
  }
  const found = platformCandidates().filter((c) => executable(c.path))
  const hit = found.find((c) => edgeAllowed() || !isEdge(c))
  if (hit) return { path: hit.path, source: hit.source, ignored }
  return { path: null, source: 'not found', ignored, edgeFound: found.find(isEdge)?.path }
}

/** Where we looked, for a "not found" message. */
export function chromeSearchDescription(): string {
  const edge = edgeAllowed()
  if (process.platform === 'darwin') return `Google Chrome${edge ? ', then Microsoft Edge,' : ''} in /Applications and ~/Applications`
  if (process.platform === 'win32') return `Chrome in Program Files, Program Files (x86) and %LOCALAPPDATA%${edge ? ', then Edge in Program Files (x86) and Program Files' : ''}`
  return `google-chrome, google-chrome-stable, chromium${edge ? ', chromium-browser, microsoft-edge and microsoft-edge-stable' : ' and chromium-browser'} on PATH`
}

/** What to tell someone whose only browser is an Edge we did not use. */
export function edgeHint(choice: ChromeChoice): string {
  return choice.edgeFound
    ? ` Microsoft Edge is installed (${choice.edgeFound}): set BROWSER_AUTOMATION_EDGE=1 to use it. It is opt-in because Edge on a managed Windows laptop may sign itself in to the Windows account.`
    : ''
}
