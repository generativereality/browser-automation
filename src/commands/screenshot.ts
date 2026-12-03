import { define } from 'gunshi'
import { consola } from 'consola'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { mkdirSync, writeFileSync } from 'node:fs'
import { guardScreenshot, resolveExistingTargetId } from '../core/resolve.js'
import { targetArgs, targetOpts } from '../core/args.js'
import { captureScreenshot, listPageTargets, parseViewport, type Viewport } from '../core/cdp.js'

const DEFAULT_DIR = join(homedir(), '.browser-automation', 'screenshots')

export const screenshotCommand = define({
  name: 'screenshot',
  description: 'Save a PNG screenshot of a tab (--full for the whole page; --viewport 390x844@3 --mobile for a phone-sized one)',
  args: {
    ...targetArgs,
    out: { type: 'string', short: 'o', description: 'Output file path (default: ~/.browser-automation/screenshots/<ts>.png)' },
    full: { type: 'boolean', description: 'Capture the full scrollable page, not just the viewport' },
    viewport: {
      type: 'string',
      description: 'Render the page at this size for the shot: WIDTHxHEIGHT or WIDTHxHEIGHT@SCALE in CSS pixels, e.g. 390x844@3 for a phone. Only for this capture; the tab keeps its window size afterwards',
    },
    mobile: { type: 'boolean', description: 'With --viewport: render as a phone (mobile viewport and touch), so mobile CSS and layouts apply' },
    reload: { type: 'boolean', description: 'With --viewport: load the page again at that size first, for pages that pick their layout in script at load time' },
  },
  async run(ctx) {
    let viewport: Viewport | undefined
    const spec = ctx.values.viewport as string | undefined
    if (spec) {
      try { viewport = parseViewport(spec, Boolean(ctx.values.mobile)) } catch (e) {
        consola.error(e instanceof Error ? e.message : String(e)); process.exit(1)
      }
    } else if (ctx.values.mobile || ctx.values.reload) {
      consola.error(`--${ctx.values.mobile ? 'mobile' : 'reload'} needs --viewport WIDTHxHEIGHT[@SCALE], e.g. --viewport 390x844@3 --mobile`)
      process.exit(1)
    }
    const targetId = await resolveExistingTargetId(targetOpts(ctx.values))
    await guardScreenshot(targetId)
    const png = await captureScreenshot(targetId, {
      fullPage: ctx.values.full as boolean | undefined,
      viewport,
      reload: Boolean(ctx.values.reload),
    })

    let out = ctx.values.out as string | undefined
    if (!out) {
      mkdirSync(DEFAULT_DIR, { recursive: true })
      const t = (await listPageTargets()).find((p) => p.id === targetId)
      const slug = (t?.title || 'page').replace(/[^a-z0-9]+/gi, '-').replace(/^-|-$/g, '').slice(0, 40) || 'page'
      out = join(DEFAULT_DIR, `${slug}.png`)
    }
    writeFileSync(out, png)
    consola.success(`Saved screenshot (${png.length} bytes${viewport ? `, ${viewport.width}x${viewport.height}@${viewport.scale}${viewport.mobile ? ' mobile' : ''}` : ''})`)
    process.stdout.write(out + '\n')
  },
})
