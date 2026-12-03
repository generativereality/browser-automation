import { define } from 'gunshi'
import { cdpPort, socketPath, usesPipe } from '../core/cdp.js'

export const portCommand = define({
  name: 'port',
  description:
    "Print the CDP port, when this Chrome has one (only with BROWSER_AUTOMATION_CDP). On the pipe, the default since 0.7, there is no port: it exits 3 and names the socket. Use the CLI's commands to drive it",
  args: {
    number: {
      type: 'boolean',
      description: 'Print the port number this account WOULD use, even on the pipe (for finding a Chrome from before 0.7, and the old launch script). Nothing listens on it',
    },
  },
  async run(ctx) {
    // **Bare, on stdout, nothing else** when there is a port, so that nothing
    // else has to reimplement `cdpPort()`.
    //
    // On the pipe there is no port, and printing one anyway was a trap: a
    // script took "9223" as an endpoint and got ECONNREFUSED, which read as a
    // dead browser or a sandbox block, and cost a live meeting transcript
    // (2026-12-02). Any script that used the number on the pipe was already
    // broken, so failing at once, with where the browser really is, is
    // strictly better. `--number` keeps the old answer for the two callers
    // that want the number itself.
    if (!usesPipe() || ctx.values.number) {
      process.stdout.write(`${cdpPort()}\n`)
      return
    }
    process.stderr.write(
      `No debugging port: this Chrome is driven over a private pipe, reachable only by this account through the broker at ${socketPath()}.\n`
      + 'Use the CLI\'s commands to drive it. '
      + '`port --number` prints the unused port number, if a script needs it.\n',
    )
    process.exit(3)
  },
})
