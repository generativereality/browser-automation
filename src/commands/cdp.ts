// `cdp` — one supported way for a script to send a Chrome DevTools Protocol call.
//
// Since 0.7 there is no debugging port: Chrome is on a private pipe behind the
// broker, reachable only by this account. Scripts that used to talk CDP to
// localhost:9223 either broke (ECONNREFUSED) or started reimplementing the
// broker's socket protocol themselves. This gives them the call without a port and without a private
// client of the protocol.
//
// ⛔ It must not be a way around the site allowlist (core/allowlist.ts). The
// broker already refuses page LOADS to unlisted sites, whoever asks. But the
// "may act here" check lives in the commands (click, fill, eval, …), so a raw
// `Runtime.evaluate` or `Input.dispatchKeyEvent` sent from here would skip it.
// So, when an allowlist is on:
//   * a page call needs the tab's site listed `interact`, except the read-only
//     methods below, which need it listed at all;
//   * a browser-level call is limited to the short list below; everything else
//     (Storage.getCookies reads every site's cookies, for one) is refused;
//   * Target.createTarget's url goes through the same check as `new`;
//   * a page call that reaches PAST its own site is refused even on an
//     `interact` site (PAGE_DENIED below): a page session can read every site's
//     cookies (Network.getAllCookies), or attach to another tab (Target.*), which
//     is exactly the cross-site reach the per-site rules exist to stop.
// With no allowlist, every call goes through, as `eval` already lets it.

import { define } from 'gunshi'
import { consola } from 'consola'
import { resolveExistingTargetId, guardAction, guardRead, guardScreenshot } from '../core/resolve.js'
import { PASSWORD_VALUES_EXPR, maskValues, scrubbingOn } from '../core/scrub.js'
import { targetArgs, targetOpts } from '../core/args.js'
import { withBrowser, withPage } from '../core/cdp.js'
import { activeAllowlist, assertMayLoad, AllowlistError } from '../core/allowlist.js'
import { readFileSync } from 'node:fs'

/** Page methods that only read. Allowed on `read` sites too. */
export const READ_ONLY_PAGE_METHODS = new Set([
  'Page.captureScreenshot',
  'Page.getLayoutMetrics',
  'Page.getFrameTree',
  'Page.getNavigationHistory',
  'DOM.getDocument',
  'DOM.getOuterHTML',
  'DOM.querySelector',
  'DOM.querySelectorAll',
  'DOM.describeNode',
  'DOM.getBoxModel',
  'Accessibility.getFullAXTree',
  'Accessibility.getPartialAXTree',
])

/** Page calls that return the page as pixels: refused on a site listed "screenshot": false. */
export const SCREENSHOT_METHODS = new Set(['Page.captureScreenshot', 'Page.startScreencast'])

/**
 * Page calls refused while an allowlist is on, whatever the site's mode: each
 * reaches beyond the tab's own site. Whole domains end in a dot.
 */
export const PAGE_DENIED = ['Network.getAllCookies', 'Network.clearBrowserCookies', 'Storage.', 'Target.', 'Browser.', 'SystemInfo.']

/** Why a page call is refused under an allowlist, or null when it may go. */
export function pageCallRefusal(method: string, params: Record<string, unknown>): string | null {
  if (PAGE_DENIED.some((d) => (d.endsWith('.') ? method.startsWith(d) : method === d))) {
    return `${method} reaches beyond this tab's site (other sites' cookies, other tabs or the whole browser)`
  }
  // Network.getCookies with no `urls` answers for the page's own URL; with
  // `urls` it can name any site, so it is refused.
  if ((method === 'Network.getCookies' || method === 'Network.setCookies' || method === 'Network.deleteCookies' || method === 'Network.setCookie')
    && ('urls' in params || 'url' in params || 'domain' in params || 'cookies' in params)) {
    return `${method} with urls, url, domain or cookies can name another site's cookies`
  }
  return null
}

/** Browser-level methods allowed while an allowlist is on. */
export const ALLOWED_BROWSER_METHODS = new Set([
  'Browser.getVersion',
  'Browser.getWindowForTarget',
  'Browser.getWindowBounds',
  'Target.getTargets',
  'Target.getTargetInfo',
  'Target.createTarget',
  'Target.closeTarget',
])

function parseParams(raw: string | undefined): Record<string, unknown> {
  if (raw === undefined || raw === '') return {}
  const text = raw === '-' ? readFileSync(0, 'utf8') : raw
  let v: unknown
  try { v = JSON.parse(text) } catch (e) {
    throw new Error(`the params are not JSON (${e instanceof Error ? e.message : String(e)}): pass an object, e.g. '{"expression":"1+1"}', or - to read it from stdin`)
  }
  if (!v || typeof v !== 'object' || Array.isArray(v)) throw new Error('the params must be a JSON object, e.g. {} or {"url":"https://example.com"}')
  return v as Record<string, unknown>
}

export const cdpCommand = define({
  name: 'cdp',
  description:
    'Send one Chrome DevTools Protocol call and print its result as JSON: to a tab (-s/-m/-t, or -F for a cross-origin iframe) or, with --browser, to the browser. '
    + 'The supported way for a script to reach CDP now that there is no debugging port. With BROWSER_AUTOMATION_ALLOWLIST set, it obeys the same site rules as the other commands. '
    + 'Positionals: METHOD (Domain.method) and optional JSON params ("-" reads them from stdin). '
    + 'Example: browser-automation cdp -s work Runtime.evaluate \'{"expression":"document.title","returnByValue":true}\'',
  args: {
    ...targetArgs,
    browser: { type: 'boolean', description: 'Send to the browser target instead of a tab (Target.*, Browser.*)' },
  },
  // METHOD and [JSON] are read from ctx.positionals, not declared: a declared
  // positional is required, and the params are optional (as `new`'s URL is).
  async run(ctx) {
    const method = ctx.positionals[1]
    if (!method || !/^[A-Z][A-Za-z]+\.[a-zA-Z]+$/.test(method)) {
      consola.error('A CDP method is required, as Domain.method, e.g. Runtime.evaluate or Target.getTargets')
      process.exit(1)
    }
    let params: Record<string, unknown>
    try { params = parseParams(ctx.positionals[2]) } catch (e) {
      consola.error(e instanceof Error ? e.message : String(e)); process.exit(1)
    }
    try {
      let result: unknown
      if (ctx.values.browser) {
        if (activeAllowlist()) {
          if (!ALLOWED_BROWSER_METHODS.has(method)) {
            throw new AllowlistError(
              `cdp --browser ${method} refused: with a site allowlist on, only ${[...ALLOWED_BROWSER_METHODS].join(', ')} go to the browser target `
              + '(a browser-level call can reach every site at once, around the per-site rules).',
            )
          }
          if (method === 'Target.createTarget') assertMayLoad(String(params.url ?? 'about:blank'))
        }
        result = await withBrowser((s) => s.send(method, params))
      } else {
        const targetId = await resolveExistingTargetId(targetOpts(ctx.values))
        if (activeAllowlist()) {
          const why = pageCallRefusal(method, params)
          if (why) throw new AllowlistError(`cdp ${method} refused with a site allowlist on: ${why}. Use the CLI's commands for this tab instead.`)
        }
        if (READ_ONLY_PAGE_METHODS.has(method)) await guardRead(`cdp ${method}`, targetId)
        else await guardAction(`cdp ${method}`, targetId)
        // Pixels: a site listed "screenshot": false is refused here as in `screenshot`.
        if (SCREENSHOT_METHODS.has(method)) await guardScreenshot(targetId)
        result = await withPage(targetId, (s) => s.send(method, params))
        // A password matches no pattern, so whatever the page's password fields
        // hold is masked by value in any page call's result, as `eval` does
        // (Runtime.evaluate, callFunctionOn, DOMSnapshot, ... can all return it).
        if (scrubbingOn()) {
          const secrets = await withPage(targetId, (s) => s.send('Runtime.evaluate', { expression: PASSWORD_VALUES_EXPR, returnByValue: true }))
            .then((r) => (r as { result?: { value?: unknown } })?.result?.value).catch(() => [])
          const masked = maskValues(JSON.stringify(result ?? {}), Array.isArray(secrets) ? secrets : [])
          process.stdout.write(masked + '\n')
          return
        }
      }
      process.stdout.write(JSON.stringify(result ?? {}) + '\n')
    } catch (e) {
      consola.error(e instanceof Error ? e.message : String(e))
      process.exit(1)
    }
  },
})
