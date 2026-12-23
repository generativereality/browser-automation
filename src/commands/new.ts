import { define } from 'gunshi'
import { assertMayLoad } from '../core/allowlist.js'
import { consola } from 'consola'
import { defaultSessionName, saveSession, loadSession } from '../core/session.js'
import { normalizeUrl } from '../core/target.js'
import { createTab } from '../core/cdp.js'
import { recordOpened } from '../core/tabs.js'
import { ensureRenderer } from '../core/renderer-wake.js'
import { probeRenderer, explainRendererFailure, withRendererDiagnosis } from '../core/renderer-health.js'
import { wantsShow, showTab, describeNotShown } from '../core/show.js'
import { ensureContextChrome } from '../core/context-launch.js'
import { activeContextName } from '../core/context-store.js'
import { tidyInPassing } from '../core/tidy.js'

export const newCommand = define({
  name: 'new',
  description: 'Open a fresh background tab for a session (does not steal focus). Optional positional: URL (default: about:blank)',
  args: {
    session: { type: 'string', short: 's', description: 'Session name (default: $BAC_SESSION or "default")' },
    force: { type: 'boolean', short: 'f', description: 'Open a new tab even if the session already has one' },
    show: {
      type: 'boolean',
      description: 'Make this the SELECTED tab in its Chrome window, so someone watching Chrome sees it — only when the automation Chrome is already the frontmost app, so it never brings Chrome over another app. Default on with BAC_SHOW_TAB=1.',
    },
  },
  async run(ctx) {
    const name = ctx.values.session || defaultSessionName()
    // url is an optional positional (args-tokens requires declared positionals).
    const url = ctx.positionals[1] ? normalizeUrl(ctx.positionals[1]) : 'about:blank'
    assertMayLoad(url)

    // A login context's Chrome is started the first time it is needed.
    await ensureContextChrome()
    const context = activeContextName()
    const existing = loadSession(name)
    if (existing && !ctx.values.force) {
      consola.warn(`Session "${name}" already maps to a tab. Use --force to open another, or just \`browser-automation goto -s ${name} <url>\`.`)
    }
    // `Target.createTarget` can HANG on a browser that cannot launch renderers,
    // rather than fail — so this half needs the diagnosis too, or the operator
    // gets a bare 30s timeout for the one failure that really is permanent.
    const targetId = await withRendererDiagnosis(() => createTab(url))
    recordOpened(targetId, name)
    saveSession({ name, targetId, url, createdAt: new Date().toISOString(), ...(context ? { context } : {}) })

    // `Target.createTarget` is a browser-level call and succeeds even when the
    // renderer behind the new tab is not ready — it returns a target id for a
    // tab that will not run a line of JavaScript for another 12 seconds, or
    // ever. Reporting success here and letting the caller discover it two
    // commands later, as a `Page.enable` timeout they will read as the site's
    // fault, is the failure this check exists for.
    const r = await ensureRenderer(targetId)
    if (r.woke) {
      consola.warn(
        `[${name}] the new tab's renderer did not start on its own, so the tab was activated `
        + `briefly to force one. The Chrome window was raised and handed straight back.`,
      )
    }
    if (!r.ok) {
      const health = await probeRenderer().catch(() => null)
      if (health && !health.ok) {
        consola.error(`[${name}] tab ${targetId.slice(0, 12)}… was created but has no working renderer.\n\n${await explainRendererFailure(health)}`)
        process.exit(1)
      }
      // The probe disagrees with this one tab: the browser can still make
      // renderers, so this is about this tab, not about Chrome.
      consola.warn(`[${name}] tab ${targetId.slice(0, 12)}… did not answer yet (${r.reason ?? r.outcome}). Chrome can still create renderers, so this is likely transient — retry the next command.`)
    }
    // Opened in the background, as always; selected afterwards only if that
    // raises nothing (core/show.ts).
    let shown = false
    if (wantsShow(ctx.values.show)) {
      const outcome = await showTab(targetId).catch(() => 'unsupported' as const)
      shown = outcome === 'shown'
      const note = describeNotShown(outcome)
      if (note) consola.info(note)
    }
    consola.success(`[${name}] opened ${shown ? 'and showed' : 'background'} tab ${targetId.slice(0, 12)}…${context ? ` in context "${context}"` : ''} → ${url}`)
    const tidied = await tidyInPassing(targetId)
    if (tidied) consola.info(tidied)
  },
})
