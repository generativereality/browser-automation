// Start Chrome on demand, when a `new`/`goto` finds none: a login context's
// (core/context-store.ts) through `launch --context`, and the user's own through
// `launch`, so it is the same launch, profile handling and renderer check as by hand.

import { spawnSync } from 'node:child_process'
import { createConnection } from 'node:net'
import { consola } from 'consola'
import { pipeUp } from './launch-pipe.js'
import { selfCommand } from './paths.js'
import { socketPath, usesPipe } from './cdp.js'
import { activeContext, listContextRecords, saveContextRecord } from './context-store.js'
import { CONTEXT_COLORS, personalizeProfile } from './profile-clone.js'

async function reachable(): Promise<boolean> {
  return pipeUp(1500)
}

/**
 * Nothing at all listens on the socket: Chrome was quit, crashed or never started.
 *
 * ⛔ Not the same as "no answer". A Chrome that is busy or hung still has its broker
 * listening, and `launch` replaces a hung one, closing every session's tabs. That
 * stays a decision for whoever runs `launch`.
 */
function nothingListens(): Promise<boolean> {
  return new Promise((resolve) => {
    const s = createConnection(socketPath())
    const done = (v: boolean) => { clearTimeout(t); s.destroy(); resolve(v) }
    const t = setTimeout(() => done(false), 3000)
    s.on('connect', () => done(false))
    s.on('error', (e: any) => done(e?.code === 'ENOENT' || e?.code === 'ECONNREFUSED'))
  })
}

export async function ensureChrome(): Promise<void> {
  const ctx = activeContext()
  if (!ctx) {
    // A browser somebody else runs on a port (BROWSER_AUTOMATION_CDP) is theirs to start.
    if (!usesPipe() || !(await nothingListens())) return
    consola.info('Chrome was not running, so it is being started. Logins are kept; tabs from before are gone.')
    const self = selfCommand(['launch'])
    const r = spawnSync(self.file, self.args, { stdio: 'inherit' })
    if (r.status !== 0) throw new Error('could not start Chrome (the reason is above) — try: browser-automation launch')
    return
  }
  if (await reachable()) return
  consola.info(
    `Starting the Chrome for context "${ctx.name}": its own window and profile. `
    + 'Whatever you sign in to or install there is kept.',
  )
  const self = selfCommand(['launch', '--context', ctx.name])
  const r = spawnSync(self.file, self.args, { stdio: 'inherit' })
  if (r.status !== 0 || !(await reachable())) {
    throw new Error(`could not start the Chrome for context "${ctx.name}" — try: browser-automation launch --context ${ctx.name}`)
  }
}

/**
 * Give a context made before 0.6.1 its window name and colour
 * (core/profile-clone.ts), the next time its Chrome is about to start. Only
 * while that Chrome is not running — it would write its own settings back
 * over these — and only once: a colour the person picked afterwards is theirs.
 */
export async function personalizeIfNeeded(): Promise<void> {
  const ctx = activeContext()
  if (!ctx || ctx.color || (await reachable())) return
  const used = new Set(listContextRecords().map((r) => r.color))
  const color = CONTEXT_COLORS.find((c) => !used.has(c.name)) ?? CONTEXT_COLORS[0]
  personalizeProfile(ctx.profileDir, ctx.name, color.argb)
  saveContextRecord({ ...ctx, color: color.name })
  consola.info(`Context "${ctx.name}": its window is ${color.name} from now on, and its profile is named "${ctx.name}".`)
}
