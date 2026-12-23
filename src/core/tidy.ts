// Tidying in passing: what `new` and `goto` do at most once an hour, and the
// look inside a page that `gc --unused` takes before it closes a tab.
//
// # Why (2026-12-23)
//
// Two days after `gc --unused` shipped, the maintainer's Mac held 122 tabs in
// 182 processes; 75 belonged to agents that had ended 2 to 23 hours before,
// because nobody runs `gc`. Two of the tabs `gc --unused` would have closed held
// something a person needed: a filled-in order and a half-written profile form.
//
//  - **Look before closing.** A tab that is showing in a window, or has text
//    typed in it, is never closed: it becomes `ask`. So does one that would not
//    answer the look, because then nobody knows.
//  - **Rest.** An idle tab is frozen (`Page.setWebLifecycleState`): its timers
//    stop, its memory and whatever is typed in it stay. Measured on Chrome 159:
//    a page using half a core used none, the text was intact, the state held
//    after the CLI disconnected, and the page could still be read. The next
//    command that addresses the tab wakes it (core/resolve.ts). It matters more
//    since 0.9.1, whose launch switches stop Chrome slowing background tabs down.
//  - **Close in passing** is on by default, the maintainer's choice (2026-12-24):
//    only closing gives memory back. It closes less than `gc --unused` (never a
//    `file:` page), and BAC_TIDY=rest or =off turns it off.

import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { activeAllowlist } from './allowlist.js'
import { closeTab, connect, listPageTargets, targetWsUrl, type CdpTarget } from './cdp.js'
import { activeContextName } from './context-store.js'
import { deleteSession, listSessions } from './session.js'
import { deleteTab, judge, listTabRecords, loadTab, markRested, parseDuration, restable, type TabRecord } from './tabs.js'

const HOME = join(homedir(), '.browser-automation')
/** Every tab the CLI closed for an agent that had ended, so it can be opened again. */
export const CLOSED_LOG = join(HOME, 'closed-tabs.jsonl')

const LOOK_MS = 3000
const EVERY_MS = 3600e3
const CLOSE_IDLE_MS = 2 * 3600e3
const REST_IDLE_MS = 30 * 60e3
/** Per pass, so that one unlucky `goto` never pays for a day's worth at once. */
const MAX_PER_PASS = 25

/**
 * Is it showing, and is anything typed in it? Answers yes/no only: what is typed
 * never leaves the page. A search box does not count. Kept identical to
 * rust/src/look.js.
 */
export const LOOK_JS = `(() => {
  const noText = new Set(['hidden', 'button', 'submit', 'reset', 'image', 'search', 'range', 'color']);
  const search = (el) => /^(q|query|search|s)$/i.test(el.name || '') || el.getAttribute('role') === 'searchbox' || !!el.closest('[role=search]');
  const typedIn = (el) => {
    const tag = el.localName;
    if (tag === 'input') {
      if (el.type === 'checkbox' || el.type === 'radio') return el.checked !== el.defaultChecked;
      if (el.type === 'file') return el.files.length > 0;
      if (noText.has(el.type)) return false;
    }
    if (tag === 'input' || tag === 'textarea') {
      if (el.disabled || el.readOnly || !el.value.trim() || /captcha/i.test(el.name + el.id) || search(el)) return false;
      return el.value !== el.defaultValue || el.getClientRects().length > 0;
    }
    if (tag === 'select') {
      const o = [...el.options];
      return o.some((x) => x.defaultSelected) ? o.some((x) => x.selected !== x.defaultSelected) : el.selectedIndex > 0;
    }
    return el.hasAttribute('contenteditable') && el.isContentEditable && !!el.textContent.trim();
  };
  const walk = (root) => {
    for (const el of root.querySelectorAll('*')) {
      if (typedIn(el)) return true;
      if (el.shadowRoot && walk(el.shadowRoot)) return true;
      if (el.localName === 'iframe') { let d = null; try { d = el.contentDocument } catch {} if (d && walk(d)) return true }
    }
    return false;
  };
  return { look: true, typed: walk(document), showing: document.visibilityState === 'visible' };
})()`

export interface Look { typed: boolean; showing: boolean }

/** null = the page did not answer, or this agent may not read that site. */
export async function lookInside(t: CdpTarget): Promise<Look | null> {
  if (activeAllowlist()) return null
  try {
    const ws = await targetWsUrl(t.id)
    if (!ws) return null
    const s = await connect(ws, { timeout: LOOK_MS })
    try {
      const r = await s.send('Runtime.evaluate', { expression: LOOK_JS, returnByValue: true }, LOOK_MS)
      const v = r.result?.value
      return v?.look === true ? { typed: !!v.typed, showing: !!v.showing } : null
    } finally { s.close() }
  } catch { return null }
}

/** Why a tab that could otherwise be closed must not be, or null. */
export function reasonToAsk(l: Look | null): string | null {
  if (!l) return 'could not look inside it, so something may be typed there'
  if (l.typed) return 'something is typed or chosen in it'
  if (l.showing) return 'it is showing in a Chrome window'
  return null
}

/** Close a tab for good: the tab, its record, its sessions, and a line to reopen it by. */
export async function closeLeftTab(t: CdpTarget, rec: TabRecord | null): Promise<boolean> {
  if (!(await closeTab(t.id).catch(() => false))) return false
  deleteTab(t.id)
  for (const s of listSessions()) if (s.targetId === t.id) deleteSession(s.name)
  try {
    mkdirSync(HOME, { recursive: true })
    appendFileSync(CLOSED_LOG, JSON.stringify({
      closedAt: new Date().toISOString(), url: t.url, title: t.title,
      ...(rec?.session ? { session: rec.session } : {}), ...(rec?.context ? { context: rec.context } : {}), lastUsedAt: rec?.lastUsedAt,
    }) + '\n', { mode: 0o600 })
  } catch { /* a missing log line never fails the command */ }
  return true
}

/** Set `state` on a tab, without selecting it. False when the page did not take it. */
async function lifecycle(targetId: string, state: 'frozen' | 'active'): Promise<boolean> {
  try {
    const ws = await targetWsUrl(targetId)
    if (!ws) return false
    const s = await connect(ws, { timeout: LOOK_MS })
    try { await s.send('Page.setWebLifecycleState', { state }, LOOK_MS); return true } finally { s.close() }
  } catch { return false }
}

/** Wake a resting tab before a command uses it. */
export async function wake(targetId: string): Promise<void> {
  if (loadTab(targetId)?.restedAt) await lifecycle(targetId, 'active')
}

/** Wake every resting tab: `-F` names an iframe, and which tab it is in is not known. */
export async function wakeAll(): Promise<void> {
  await Promise.all(listTabRecords().filter((r) => r.restedAt).map(async (r) => {
    if (await lifecycle(r.targetId, 'active')) markRested(r.targetId, false)
  }))
}

/** True once an hour per Chrome; stamps the hour before the work, so a second command does not start it too. */
function due(): boolean {
  const every = process.env.BAC_TIDY_EVERY ? parseDuration(process.env.BAC_TIDY_EVERY) : EVERY_MS
  const f = join(HOME, `tidied-${activeContextName() ?? 'default'}`)
  try { if (Date.now() - Number(readFileSync(f, 'utf8')) < every) return false } catch { /* never yet */ }
  try { mkdirSync(HOME, { recursive: true }); writeFileSync(f, String(Date.now())); return true } catch { return false }
}

const site = (t: CdpTarget) => { try { return new URL(t.url ?? '').host || (t.url ?? '').slice(0, 40) } catch { return (t.url ?? '').slice(0, 40) } }

/**
 * The hourly pass. Returns the line to print, or null when there was nothing to
 * say. Never throws: the command it rides on has already succeeded.
 */
export async function tidyInPassing(current: string): Promise<string | null> {
  const mode = process.env.BAC_TIDY || 'close'
  if ((mode !== 'rest' && mode !== 'close') || activeAllowlist()) return null
  try {
    if (!due()) return null
    const recs = new Map(listTabRecords().filter((r) => r.opened && r.targetId !== current).map((r) => [r.targetId, r]))
    if (!recs.size) return null
    const closeIdle = process.env.BAC_TIDY_IDLE ? parseDuration(process.env.BAC_TIDY_IDLE) : CLOSE_IDLE_MS
    const restIdle = process.env.BAC_TIDY_IDLE ? closeIdle : REST_IDLE_MS
    const now = Date.now()
    const oldest = (await listPageTargets()).filter((t) => recs.has(t.id))
      .sort((a, b) => Date.parse(recs.get(a.id)!.lastUsedAt) - Date.parse(recs.get(b.id)!.lastUsedAt))
    // A page from this computer's disk is often one put up for the person to read.
    const mayClose = (t: CdpTarget) => mode === 'close' && !/^file:/i.test(t.url ?? '')
      && judge(recs.get(t.id)!, closeIdle, now).verdict === 'close'
    const work = oldest.filter((t) => mayClose(t) || restable(recs.get(t.id)!, restIdle, now)).slice(0, MAX_PER_PASS)
    const closed: string[] = []
    let rested = 0
    await Promise.all(work.map(async (t) => {
      const look = await lookInside(t)
      // Used while we looked: leave it.
      const rec = loadTab(t.id)
      if (!look || !rec || rec.lastUsedAt !== recs.get(t.id)!.lastUsedAt) return
      if (mayClose(t) && !reasonToAsk(look)) {
        if (await closeLeftTab(t, rec)) closed.push(site(t))
      } else if (!look.showing && restable(rec, restIdle, now)) {
        // Marked first: a command that comes in between then wakes it.
        markRested(t.id, true)
        const ok = await lifecycle(t.id, 'frozen')
        if (ok && loadTab(t.id)?.lastUsedAt === rec.lastUsedAt) { rested++; return }
        // It did not take, or a command started using the tab meanwhile.
        await lifecycle(t.id, 'active')
        markRested(t.id, false)
      }
    }))
    const said = [
      closed.length ? `closed ${closed.length} tab(s) left by agents that have ended (${closed.slice(0, 5).join(', ')}${closed.length > 5 ? ', …' : ''}; all in ${CLOSED_LOG})` : '',
      rested ? `${rested} idle tab(s) now rest until their next command` : '',
    ].filter(Boolean)
    return said.length ? `Tidied in passing: ${said.join('; ')}.` : null
  } catch { return null }
}
