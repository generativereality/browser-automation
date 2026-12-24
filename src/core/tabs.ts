// Which tabs did THIS agent open? One tiny JSON file per tab the CLI touched,
// keyed by targetId, under ~/.browser-automation/tabs/.
//
// # Why (2026-12-21)
//
// The shared automation Chrome on the maintainer's Mac had 42 tabs and 65
// renderer processes open, most of them pages sessions had opened and never
// closed. An automatic cleanup was ruled out: a tab an agent did not open may
// be one the person opened by hand, or one that was open before the session
// and that it only used. So the CLI keeps the facts that tell the two apart,
// and the agent acts on them:
//
//  - `opened: true` only for a tab this CLI created (`new`, or `goto -s` when
//    the session had no live tab). A tab adopted with `bind`, or addressed with
//    `-m`/`-t`, is recorded as used, never as opened.
//  - `openedBy`: the agent that ran the command (BAC_OWNER, else Claude Code's
//    CLAUDE_CODE_SESSION_ID; its process id from BAC_OWNER_PID or CLAUDE_PID),
//    so `list --mine` / `close --mine` find this agent's tabs and `gc --unused`
//    can tell whether their opener still runs.
//  - `lastUsedAt`/`lastUsedBy`: every command that resolves a tab stamps it.
//
// Per tab, not per session, because session names are reused and `new
// --force` rebinds them: the old tab stays open, and a record keyed by the
// session name would forget that this CLI opened it.

import { homedir } from 'node:os'
import { join } from 'node:path'
import { mkdirSync, writeFileSync, readFileSync, existsSync, rmSync, readdirSync } from 'node:fs'
import { activeContextName } from './context-store.js'

const DIR = join(homedir(), '.browser-automation', 'tabs')

export interface Agent {
  /** A stable id for the agent session (BAC_OWNER, or Claude Code's session id). */
  id?: string
  /** The agent's own process, for "is it still running?". */
  pid?: number
}

export interface TabRecord {
  targetId: string
  /** True only when this CLI created the tab. */
  opened: boolean
  openedAt?: string
  openedBy?: Agent
  /** The session name it was opened or last used under. */
  session?: string
  context?: string
  lastUsedAt: string
  lastUsedBy?: Agent
  /**
   * Equal to `lastUsedAt` when a CLI that wakes resting tabs wrote it. An older
   * copy (an app can bundle its own) moves `lastUsedAt` alone, and a tab it
   * drives must not be put to rest: it would never wake it.
   */
  wakesAt?: string
  /** Set while the tab is resting (frozen, core/tidy.ts). */
  restedAt?: string
  /** `focus --raise` put it in front of the person: it may be theirs to finish. */
  raisedAt?: string
}

/** Who is running this command, as far as the environment says. */
export function currentAgent(): Agent | undefined {
  const id = process.env.BAC_OWNER || process.env.CLAUDE_CODE_SESSION_ID || undefined
  const pidText = process.env.BAC_OWNER_PID || process.env.CLAUDE_PID || ''
  const pid = /^\d+$/.test(pidText) ? Number(pidText) : undefined
  if (!id && !pid) return undefined
  return { ...(id ? { id } : {}), ...(pid ? { pid } : {}) }
}

/** true = running, false = ended, undefined = cannot tell (no pid recorded). */
export function agentRunning(a: Agent | undefined): boolean | undefined {
  if (!a?.pid) return undefined
  try { process.kill(a.pid, 0); return true } catch (e: any) { return e?.code === 'EPERM' }
}

export function sameAgent(a: Agent | undefined, b: Agent | undefined): boolean {
  if (!a || !b) return false
  if (a.id && b.id) return a.id === b.id
  return !!a.pid && a.pid === b.pid
}

function file(targetId: string): string {
  return join(DIR, `${targetId.replace(/[^A-Za-z0-9_-]/g, '_')}.json`)
}

export function loadTab(targetId: string): TabRecord | null {
  try { return JSON.parse(readFileSync(file(targetId), 'utf8')) as TabRecord } catch { return null }
}

function save(r: TabRecord): void {
  try {
    mkdirSync(DIR, { recursive: true })
    writeFileSync(file(r.targetId), JSON.stringify(r, null, 2))
  } catch { /* bookkeeping only: never fail a command over it */ }
}

/** This CLI just created `targetId`. */
export function recordOpened(targetId: string, session?: string): void {
  const now = new Date().toISOString()
  const me = currentAgent()
  const context = activeContextName()
  save({
    targetId, opened: true, openedAt: now, ...(me ? { openedBy: me } : {}),
    ...(session ? { session } : {}), ...(context ? { context } : {}),
    lastUsedAt: now, wakesAt: now, ...(me ? { lastUsedBy: me } : {}),
  })
}

/** A command just used `targetId` (found, bound, or opened earlier). */
export function recordUsed(targetId: string, session?: string): void {
  const prev = loadTab(targetId)
  const me = currentAgent()
  const context = activeContextName()
  const now = new Date().toISOString()
  const { restedAt: _woken, ...was } = prev ?? ({} as Partial<TabRecord>)
  save({
    ...(prev ? (was as TabRecord) : { targetId, opened: false, ...(context ? { context } : {}) }),
    ...(session ? { session } : {}),
    lastUsedAt: now, wakesAt: now,
    ...(me ? { lastUsedBy: me } : {}),
  })
}

/** The tab was put to rest, or woken. */
export function markRested(targetId: string, resting: boolean): void {
  const r = loadTab(targetId)
  if (!r) return
  delete r.restedAt
  save(resting ? { ...r, restedAt: new Date().toISOString() } : r)
}

/** `focus --raise` showed this tab to the person. */
export function markRaised(targetId: string): void {
  const r = loadTab(targetId)
  if (r) save({ ...r, raisedAt: new Date().toISOString() })
}

/** May an idle tab be put to rest? Only one this CLI opened, and that its user's CLI will wake. */
export function restable(r: TabRecord, idleMs: number, now = Date.now()): boolean {
  return r.opened && !r.restedAt && r.wakesAt === r.lastUsedAt && now - Date.parse(r.lastUsedAt) >= idleMs
}

export function deleteTab(targetId: string): void {
  try { if (existsSync(file(targetId))) rmSync(file(targetId)) } catch { /* ignore */ }
}

/** Records for the Chrome THIS command drives (the user's own, or the active context's). */
export function listTabRecords(): TabRecord[] {
  if (!existsSync(DIR)) return []
  const ctx = activeContextName()
  const out: TabRecord[] = []
  for (const f of readdirSync(DIR)) {
    if (!f.endsWith('.json')) continue
    try {
      const r = JSON.parse(readFileSync(join(DIR, f), 'utf8')) as TabRecord
      if ((r.context ?? undefined) === ctx) out.push(r)
    } catch { /* skip a torn file */ }
  }
  return out
}

/** "2h", "30m", "1d", "90s" or plain minutes → milliseconds. */
export function parseDuration(s: string): number {
  const m = /^(\d+(?:\.\d+)?)\s*(s|m|h|d)?$/i.exec(s.trim())
  if (!m) throw new Error(`not a duration: "${s}" (use e.g. 30m, 2h, 1d)`)
  const n = Number(m[1])
  const unit = (m[2] ?? 'm').toLowerCase()
  return n * ({ s: 1e3, m: 60e3, h: 3600e3, d: 86400e3 } as Record<string, number>)[unit]
}

export function ago(iso: string | undefined, now = Date.now()): string {
  if (!iso) return '?'
  const ms = now - Date.parse(iso)
  if (!Number.isFinite(ms)) return '?'
  const m = Math.round(ms / 60e3)
  if (m < 60) return `${m}m`
  const h = Math.round(m / 60)
  if (h < 48) return `${h}h`
  return `${Math.round(h / 24)}d`
}

export type Verdict = 'close' | 'keep' | 'ask'

/**
 * The CLI's reading of one open tab, for `gc --unused`. Conservative: it says
 * `close` only for a tab this CLI opened, whose opener is known to have ended,
 * and that nobody has used for `idleMs`; the caller then looks inside the page
 * (core/tidy.ts) before closing it. Anything it cannot vouch for is `ask`,
 * which the agent takes to the person; it is never closed by the CLI.
 */
export function judge(rec: TabRecord | null, idleMs: number, now = Date.now()): { verdict: Verdict; why: string } {
  if (!rec) return { verdict: 'ask', why: 'no record of who opened it (opened by hand, or before this CLI kept records)' }
  const idle = now - Date.parse(rec.lastUsedAt)
  const lastUser = rec.lastUsedBy ?? rec.openedBy
  if (agentRunning(lastUser) === true) return { verdict: 'keep', why: `used ${ago(rec.lastUsedAt, now)} ago by an agent that is still running` }
  if (agentRunning(rec.openedBy) === true) return { verdict: 'keep', why: 'its opener is still running' }
  if (idle < idleMs) return { verdict: 'keep', why: `used ${ago(rec.lastUsedAt, now)} ago` }
  if (!rec.opened) return { verdict: 'ask', why: `found open, not opened by this CLI; last used ${ago(rec.lastUsedAt, now)} ago` }
  if (agentRunning(rec.openedBy) === undefined) return { verdict: 'ask', why: `opened ${ago(rec.openedAt, now)} ago by an unknown agent; idle ${ago(rec.lastUsedAt, now)}` }
  if (rec.raisedAt) return { verdict: 'ask', why: `was brought to the front for the person; idle ${ago(rec.lastUsedAt, now)}` }
  return { verdict: 'close', why: `opened by an agent that has ended; idle ${ago(rec.lastUsedAt, now)}` }
}
