import { define } from 'gunshi'
import { consola } from 'consola'
import { defaultSessionName, deleteSession, listSessions } from '../core/session.js'
import { resolveExistingTargetId } from '../core/resolve.js'
import { targetArgs, targetOpts } from '../core/args.js'
import { closeTab, listPageTargets } from '../core/cdp.js'
import { currentAgent, deleteTab, listTabRecords, sameAgent } from '../core/tabs.js'

export const closeCommand = define({
  name: 'close',
  description: 'Forget a session binding (tab stays open by default). Pass --tab to also close the browser tab',
  args: {
    ...targetArgs,
    tab: { type: 'boolean', description: 'Also close the actual browser tab (destructive; off by default)' },
    mine: { type: 'boolean', description: 'Close every tab THIS agent opened (see `list --mine`) and forget their sessions: the step to run when your work is done. Never closes a tab you found open or adopted with bind/-m/-t.' },
    dry: { type: 'boolean', description: 'With --mine: show what would be closed, change nothing' },
  },
  async run(ctx) {
    if (ctx.values.mine) return closeMine(!!ctx.values.dry)
    const opts = targetOpts(ctx.values)
    let targetId: string
    try {
      targetId = await resolveExistingTargetId(opts)
    } catch (e) {
      consola.warn(e instanceof Error ? e.message : String(e))
      return
    }

    // Default is non-destructive: only close the tab if explicitly asked.
    if (ctx.values.tab) {
      const ok = await closeTab(targetId).catch(() => false)
      deleteTab(targetId)
      consola.log(ok ? `Closed tab ${targetId.slice(0, 12)}….` : `Tab ${targetId.slice(0, 12)}… was already gone.`)
    }

    // Forget any session(s) bookmarking this tab.
    const forgotten: string[] = []
    for (const s of listSessions()) {
      if (s.targetId === targetId) { deleteSession(s.name); forgotten.push(s.name) }
    }
    // Pure session mode: forget the named session even if its tab was already stale.
    if (!opts.match && !opts.target) {
      const name = opts.session || defaultSessionName()
      if (!forgotten.includes(name)) { deleteSession(name); forgotten.push(name) }
    }

    if (forgotten.length) consola.success(`Forgot session(s): ${forgotten.join(', ')}.`)
    else if (!ctx.values.tab) consola.info('No session bound to that tab and --tab not given — nothing to do.')
  },
})

async function closeMine(dry: boolean): Promise<void> {
  const me = currentAgent()
  if (!me) {
    consola.error('Cannot tell which agent you are: set BAC_OWNER (any stable id for your session) before opening tabs, and `--mine` finds them.')
    process.exit(1)
  }
  const live = new Map((await listPageTargets()).map((t) => [t.id, t]))
  const mine = listTabRecords().filter((r) => r.opened && sameAgent(r.openedBy, me))
  let closed = 0
  for (const r of mine) {
    const t = live.get(r.targetId)
    if (!t) { if (!dry) deleteTab(r.targetId); continue }
    if (!dry) {
      await closeTab(r.targetId).catch(() => false)
      deleteTab(r.targetId)
      for (const s of listSessions()) if (s.targetId === r.targetId) deleteSession(s.name)
    }
    closed++
    consola.log(`  ${dry ? 'would close' : 'closed'}  ${r.targetId.slice(0, 12)}  ${r.session ? `(${r.session}) ` : ''}${(t.url ?? '').slice(0, 70)}`)
  }
  consola.success(`${closed} tab(s) you opened ${dry ? 'would be closed' : 'closed'}. Tabs you found open were left alone.`)
}
