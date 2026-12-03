import { define } from 'gunshi'
import { consola } from 'consola'
import { guardAction, resolveExistingTargetId } from '../core/resolve.js'
import { targetArgs, targetOpts } from '../core/args.js'
import { evaluate } from '../core/cdp.js'
import { PASSWORD_VALUES_EXPR, maskValues, scrubbingOn } from '../core/scrub.js'

export const evalCommand = define({
  name: 'eval',
  description: 'Evaluate a JS expression in the tab and print the result (power-user escape hatch)',
  args: {
    ...targetArgs,
    expr: { type: 'positional', description: 'JS expression to evaluate' },
  },
  async run(ctx) {
    const expr = ctx.positionals[1]
    if (!expr) { consola.error('A JS expression is required'); process.exit(1) }
    const targetId = await resolveExistingTargetId(targetOpts(ctx.values))
    await guardAction('eval', targetId)
    const v = await evaluate(targetId, expr)
    let out = typeof v === 'string' ? v : JSON.stringify(v, null, 2)
    // A password matches no pattern, so whatever is in the page's password
    // fields is masked by value (core/scrub.ts); the patterns run on top.
    if (scrubbingOn()) {
      const secrets = await evaluate(targetId, PASSWORD_VALUES_EXPR).catch(() => [])
      out = maskValues(out ?? '', Array.isArray(secrets) ? secrets : [])
    }
    process.stdout.write(out + '\n')
  },
})
