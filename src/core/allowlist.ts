// The site allowlist: which sites a Chrome may load, and on which of them an
// agent may act (click, type, run script) rather than only read.
//
// # Why it exists
//
// The CLI pre-approves only reading commands in its skill, but that check is
// Claude Code's, and long-running sessions often run with its permission
// prompts off. Then nothing stopped a misled agent from clicking or typing on
// any site the profile is signed in to. This is a check of the CLI's own, which
// holds whatever the permission mode.
//
// # Where it is enforced
//
//   * Page loads: in the broker (core/broker.ts), which holds Chrome's only
//     DevTools pipe. It attaches to every tab as it is created and pauses each
//     top-level document request, so a load to a site not on the list fails
//     however it started: `goto`, a click, a script, a redirect.
//   * Acting: in the commands that act on a page (click, fill, key, eval,
//     upload, setfiles, drop, download), before they send anything. They refuse
//     on a site whose entry is `read`.
//
// # The limit
//
// Anything the same OS user can change, a process running as that user can
// change too: the list file, or this CLI. The list guards against accidents and
// against a page that misleads an agent, not against a determined person at the
// keyboard. Keep the list under review (in a repository, changed by pull
// request) so a change to it is seen.
//
// # Turning it on
//
// Set BROWSER_AUTOMATION_ALLOWLIST to a directory. Each Chrome reads the file
// named after its login context, `<context>.json`, or `default.json` for the
// person's own automation Chrome. Unset, nothing is checked, exactly as before.
// Set, and the file is missing or unreadable, every site is refused: a list that
// cannot be read never means "allow everything".
//
//   {
//     "sites": [
//       { "site": "app.example.com", "mode": "interact", "reason": "…" },
//       { "site": "*.example.org",         "mode": "read" },
//       { "site": "localhost",             "mode": "interact" },
//       { "site": "mail.example.com",      "mode": "interact", "screenshot": false },
//       { "site": "file:",                 "mode": "read" }
//     ]
//   }
//
// `site` is a host name, `*.` plus a domain for its subdomains (not the domain
// itself), `*` for every http(s) site (for a profile with no logins in it), or
// `file:` for local files. `"screenshot": false` refuses `screenshot` there: credential
// masking (core/scrub.ts) works on text, and a screenshot is pixels. The first matching entry wins. Ports are ignored. Pages with no network
// origin (about:blank, data:, blob:, Chrome's own error page) are always allowed.

import { readFileSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { brokerStatePath } from './cdp.js'

export type SiteMode = 'read' | 'interact'

export interface SiteEntry {
  site: string
  mode: SiteMode
  /** false: `screenshot` is refused there. Masking works on text, and a screenshot is pixels. Default true. */
  screenshot?: boolean
  reason?: string
}

export interface Allowlist {
  /** The file it came from, for messages. */
  file: string
  sites: SiteEntry[]
  /** Why the file could not be used, when it could not: then nothing is allowed. */
  error?: string
}

export interface Decision {
  allowed: boolean
  mode: SiteMode | null
  /** The site key the URL was judged by (`host`, `file:`, or the scheme). */
  site: string
  /** May `screenshot` capture this page? */
  screenshot: boolean
  why: string
}

export const ENV = 'BROWSER_AUTOMATION_ALLOWLIST'

/** The directory, or null when the allowlist is off. */
export function allowlistDir(env: NodeJS.ProcessEnv = process.env): string | null {
  const v = env[ENV]
  // A relative path is taken from the current directory, so a project can set it
  // once for everyone (`.claude/browser-allowlist`); the broker resolves it when
  // Chrome starts, and keeps that path for as long as Chrome runs.
  return v && v.trim() ? resolve(v.trim()) : null
}

export function allowlistFile(dir: string, context: string | undefined): string {
  return join(dir, `${context || 'default'}.json`)
}

function parse(file: string, text: string): Allowlist {
  let raw: any
  try { raw = JSON.parse(text) } catch (e) {
    return { file, sites: [], error: `not valid JSON: ${e instanceof Error ? e.message : String(e)}` }
  }
  if (!raw || !Array.isArray(raw.sites)) return { file, sites: [], error: 'it has no "sites" list' }
  const sites: SiteEntry[] = []
  for (const [i, s] of raw.sites.entries()) {
    if (!s || typeof s.site !== 'string' || !s.site.trim()) return { file, sites: [], error: `sites[${i}] has no "site"` }
    if (s.mode !== 'read' && s.mode !== 'interact') return { file, sites: [], error: `sites[${i}] ("${s.site}") has mode ${JSON.stringify(s.mode)}: use "read" or "interact"` }
    if (s.screenshot !== undefined && typeof s.screenshot !== 'boolean') return { file, sites: [], error: `sites[${i}] ("${s.site}") has screenshot ${JSON.stringify(s.screenshot)}: use true or false` }
    sites.push({ site: s.site.trim().toLowerCase(), mode: s.mode, ...(s.screenshot === false ? { screenshot: false } : {}), reason: typeof s.reason === 'string' ? s.reason : undefined })
  }
  return { file, sites }
}

const cache = new Map<string, { mtimeMs: number; list: Allowlist }>()

/** Read the list for a context. Re-read when the file changes, so a long-lived broker follows edits. */
export function loadAllowlist(dir: string, context: string | undefined): Allowlist {
  return loadAllowlistFile(allowlistFile(dir, context), context ? `context "${context}"` : 'your own automation Chrome')
}

/** Read one list file. `whose` names the Chrome it is for, in the message when it is missing. */
export function loadAllowlistFile(file: string, whose = 'this Chrome'): Allowlist {
  let mtimeMs: number
  try { mtimeMs = statSync(file).mtimeMs } catch {
    return { file, sites: [], error: `there is no allowlist file for ${whose} at ${file}` }
  }
  const hit = cache.get(file)
  if (hit && hit.mtimeMs === mtimeMs) return hit.list
  let list: Allowlist
  try { list = parse(file, readFileSync(file, 'utf8')) } catch (e) {
    list = { file, sites: [], error: `it could not be read: ${e instanceof Error ? e.message : String(e)}` }
  }
  cache.set(file, { mtimeMs, list })
  return list
}

/** Schemes with no network origin: nothing to allow or refuse. */
const ALWAYS = new Set(['about:', 'data:', 'blob:', 'chrome-error:'])

function matches(pattern: string, host: string): boolean {
  if (pattern === '*') return true
  if (pattern.startsWith('*.')) return host.endsWith(pattern.slice(1)) && host.length > pattern.length - 1
  return host === pattern
}

/** May this Chrome load `url`, and if so, may an agent act on it? */
export function decide(url: string, list: Allowlist): Decision {
  let u: URL
  try { u = new URL(url) } catch {
    return { allowed: false, mode: null, site: url, screenshot: false, why: `"${url}" is not a URL` }
  }
  if (ALWAYS.has(u.protocol)) return { allowed: true, mode: 'interact', site: u.protocol, screenshot: true, why: 'no network origin' }
  if (list.error) return { allowed: false, mode: null, site: u.protocol, screenshot: false, why: `the allowlist ${list.file} cannot be used: ${list.error}` }
  let site: string
  if (u.protocol === 'file:') site = 'file:'
  else if (u.protocol === 'http:' || u.protocol === 'https:') site = u.hostname.toLowerCase().replace(/^\[|\]$/g, '')
  else return { allowed: false, mode: null, site: u.protocol, screenshot: false, why: `${u.protocol} pages are not allowed (only http, https and file can be listed)` }
  const hit = list.sites.find((s) => (s.site === 'file:' ? site === 'file:' : site !== 'file:' && matches(s.site, site)))
  if (!hit) return { allowed: false, mode: null, site, screenshot: false, why: `${site} is not on the allowlist (${list.file})` }
  return { allowed: true, mode: hit.mode, site, screenshot: hit.screenshot !== false, why: hit.reason ?? `listed as ${hit.mode}` }
}

/**
 * The list file the RUNNING broker for this Chrome enforces: a path, `null` when a
 * broker runs with no allowlist, `undefined` when no broker is running.
 */
export function enforcedByBroker(): string | null | undefined {
  let st: any
  try { st = JSON.parse(readFileSync(brokerStatePath(), 'utf8')) } catch { return undefined }
  if (typeof st?.brokerPid === 'number') {
    try { process.kill(st.brokerPid, 0) } catch (e: any) { if (e?.code === 'ESRCH') return undefined }
  }
  return typeof st?.allowlist === 'string' ? st.allowlist : null
}

/**
 * The list for the Chrome this process talks to, or null when the allowlist is off.
 *
 * When the broker for this Chrome enforces a list, that file decides, and this
 * process's own BROWSER_AUTOMATION_ALLOWLIST is ignored. Otherwise a command could
 * unset the variable to skip the action check, or, with a relative directory, read
 * another checkout's file from another working directory. Only with no guarding
 * broker does the variable decide.
 */
export function activeAllowlist(): Allowlist | null {
  const enforced = enforcedByBroker()
  if (typeof enforced === 'string') return loadAllowlistFile(enforced, 'the Chrome in use')
  const dir = allowlistDir()
  return dir ? loadAllowlist(dir, process.env.BROWSER_AUTOMATION_CONTEXT || undefined) : null
}

export class AllowlistError extends Error {}

/**
 * Refuse an action (click, fill, eval, …) on a page whose site is not listed
 * as `interact`. A no-op when the allowlist is off.
 */
export function assertMayAct(command: string, url: string | undefined): void {
  const list = activeAllowlist()
  if (!list) return
  const d = decide(url || 'about:blank', list)
  if (!d.allowed) throw new AllowlistError(`${command} refused: ${d.why}`)
  if (d.mode !== 'interact') {
    throw new AllowlistError(
      `${command} refused: ${d.site} is listed as read-only in ${list.file}. `
      + 'Use read, snapshot or screenshot there, or change its entry to "interact" in the allowlist (by review).',
    )
  }
}

/** Refuse a screenshot of a page whose site entry says `"screenshot": false`. A no-op when the allowlist is off. */
export function assertMayScreenshot(url: string | undefined): void {
  const list = activeAllowlist()
  if (!list) return
  const d = decide(url || 'about:blank', list)
  if (!d.allowed) throw new AllowlistError(`screenshot refused: ${d.why}`)
  if (!d.screenshot) {
    throw new AllowlistError(
      `screenshot refused: ${d.site} is listed with "screenshot": false in ${list.file}, because a screenshot is pixels and credential masking works on text. `
      + 'Read the page with read or snapshot instead.',
    )
  }
}

/** Refuse a navigation the broker would refuse anyway, with a clearer message than a failed load. */
export function assertMayLoad(url: string): void {
  const list = activeAllowlist()
  if (!list) return
  const d = decide(url, list)
  if (!d.allowed) throw new AllowlistError(`refused to open ${url}: ${d.why}`)
}
