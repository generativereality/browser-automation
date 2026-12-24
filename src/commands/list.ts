import { define } from 'gunshi'
import { consola } from 'consola'
import { listSessions } from '../core/session.js'
import { cdpPort, listPageTargets, listTargets, usesPipe } from '../core/cdp.js'
import { activeContextName } from '../core/context-store.js'
import { currentAgent, listTabRecords, sameAgent, ago } from '../core/tabs.js'

export const listCommand = define({
  name: 'list',
  description: 'List sessions and every open tab (with targetId + title) so you can pick -m/-t. Add --frames to also list cross-origin child iframes (OOPIFs) addressable with -F/-t.',
  args: {
    json: { type: 'boolean', description: 'Output raw JSON' },
    all: { type: 'boolean', description: 'Also list stale session bookmarks (tabs that no longer exist), instead of just counting them' },
    frames: { type: 'boolean', description: 'Also list cross-origin child iframes (OOPIFs) — their targetIds/URLs let you drive Stripe Elements, embedded SSO widgets, etc. via -F <substr> or -t <id>.' },
    mine: { type: 'boolean', description: 'Only the tabs THIS agent opened (new, or goto -s that had to open one): the ones to close with `close --mine` when done. Never lists a tab it found open. Identity: $BAC_OWNER or Claude Code\'s session id.' },
  },
  async run(ctx) {
    const sessions = listSessions()
    // "0 tabs" is only true of a browser that answered. An agent that cannot reach the
    // browser (a sandbox in the way, none running) must not read it as an empty one.
    let unreachable: string | undefined
    const targets = await listPageTargets().catch((e: unknown) => {
      unreachable = `Could not reach the browser, so its tabs are unknown: ${e instanceof Error ? e.message : String(e)}`
      return []
    })
    const failUnreachable = (): never => {
      consola.error(unreachable)
      process.exit(1)
    }
    if (ctx.values.mine) {
      const me = currentAgent()
      if (!me) {
        consola.error('Cannot tell which agent you are: set BAC_OWNER (any stable id for your session) before opening tabs, and `--mine` finds them.')
        process.exit(1)
      }
      if (unreachable) failUnreachable()
      const live = new Map(targets.map((t) => [t.id, t]))
      const mine = listTabRecords().filter((r) => r.opened && sameAgent(r.openedBy, me) && live.has(r.targetId))
      if (ctx.values.json) {
        process.stdout.write(JSON.stringify(mine.map((r) => ({ ...r, url: live.get(r.targetId)?.url, title: live.get(r.targetId)?.title })), null, 2) + '\n')
        return
      }
      consola.log(`# tabs you opened (${mine.length}) — \`close --mine\` closes them; tabs you found open are not listed and never yours to close`)
      for (const r of mine) {
        const t = live.get(r.targetId)!
        const title = (t.title ?? '').replace(/\s+/g, ' ').slice(0, 28)
        consola.log(`  ${r.targetId.slice(0, 12)}  ${r.session ? `(${r.session}) ` : ''}${title.padEnd(28)}  used ${ago(r.lastUsedAt)} ago  ${(t.url ?? '').slice(0, 60)}`)
      }
      return
    }
    const frames = ctx.values.frames
      ? (await listTargets().catch(() => [])).filter((t) => t.type === 'iframe')
      : []

    if (ctx.values.json) {
      process.stdout.write(JSON.stringify({ sessions, targets, ...(ctx.values.frames ? { frames } : {}), ...(unreachable ? { error: unreachable } : {}) }, null, 2) + '\n')
      if (unreachable) failUnreachable()
      return
    }

    if (unreachable) {
      if (sessions.length) consola.log(`# sessions (${sessions.length} saved; which are live is unknown)`)
      failUnreachable()
    }

    // **Stale bookmarks are counted, not listed.** Nothing prunes
    // ~/.browser-automation/sessions/, so it grows one file per session name
    // for ever: on 2026-09-11 this printed 105 session lines, most of them
    // [stale], for a Chrome holding 24 tabs. That wall of text was read as
    // "there are a hundred tabs open" and became the leading theory for a
    // renderer failure that has nothing to do with tab count — a healthy Chrome
    // has been driven to 421 tabs with every renderer alive. Hours went into it.
    // The stale ones are bookkeeping; the live ones are the answer.
    const liveIds = new Set(targets.map((t) => t.id))
    const live = sessions.filter((s) => liveIds.has(s.targetId))
    const stale = sessions.filter((s) => !liveIds.has(s.targetId))
    const shown = ctx.values.all ? sessions : live
    if (shown.length) {
      consola.log(`# sessions (${shown.length}${ctx.values.all ? '' : ' live'})`)
      for (const s of shown) {
        consola.log(`  ${s.name.padEnd(16)} [${liveIds.has(s.targetId) ? 'live' : 'stale'}] ${s.context ? `{${s.context}} ` : ''}${s.url ?? ''}`)
      }
    } else if (sessions.length) {
      consola.log(`# sessions (0 live)`)
    }
    if (stale.length && !ctx.values.all) {
      consola.log(`  + ${stale.length} stale bookmark(s) whose tab is gone — \`list --all\` to see them, \`gc --sessions\` to clear them`)
    }
    if (sessions.length) consola.log('')
    const ctxName = activeContextName()
    consola.log(`# open tabs (${targets.length}) in ${ctxName ? `context "${ctxName}"'s Chrome` : 'your automation Chrome'} ${usesPipe() ? '' : ` (:${cdpPort()})`} — address with -t <id> or -m <substr>`)
    for (const t of targets) {
      const owner = sessions.find((s) => s.targetId === t.id)
      const title = (t.title ?? '').replace(/\s+/g, ' ').slice(0, 28)
      consola.log(`  ${t.id.slice(0, 12)}  ${owner ? `(${owner.name}) ` : ''}${title.padEnd(28)}  ${(t.url ?? '').slice(0, 70)}`)
    }
    if (ctx.values.frames) {
      consola.log('')
      consola.log(`# cross-origin iframes (${frames.length}) — address with -F <substr> or -t <id>`)
      for (const f of frames) {
        const title = (f.title ?? '').replace(/\s+/g, ' ').slice(0, 28)
        consola.log(`  ${f.id.slice(0, 12)}  ${title.padEnd(28)}  ${(f.url ?? '').slice(0, 70)}`)
      }
    }
  },
})
