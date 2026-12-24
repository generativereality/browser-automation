// Asking the system which programs run (`ps`, `pgrep`), with a time limit.
//
// On 2026-12-23 listing every process hung on a Mac that had been up for two
// weeks: `ps -p <pid>` answered, `ps -A` never did, and it did not die when
// killed. `doctor`, `launch` and `context` waited for it for good. execFileSync's
// own `timeout` does not help: it kills the program, then waits for it to exit.
// So the program is left behind, and the answer is "cannot tell", which no
// caller may read as "no".

import { spawn } from 'node:child_process'

export type Listing =
  | { state: 'ok'; out: string }
  | { state: 'none' } // it ran and found nothing, or could not be run
  | { state: 'unknown' } // it did not answer in time

const LIMIT_MS = 5000

/** One hung listing is enough: every later one in this command would add another. */
let hung = false

export function listProcesses(file: 'ps' | 'pgrep', args: string[]): Promise<Listing> {
  if (hung) return Promise.resolve({ state: 'unknown' })
  const limit = Number(process.env.BROWSER_AUTOMATION_LIST_TIMEOUT) || LIMIT_MS
  return new Promise((resolve) => {
    const child = spawn(file, args, { stdio: ['ignore', 'pipe', 'ignore'] })
    const chunks: Buffer[] = []
    const timer = setTimeout(() => {
      hung = true
      child.kill('SIGKILL')
      // Neither the program nor its pipe may keep this command alive.
      child.stdout.destroy()
      child.unref()
      resolve({ state: 'unknown' })
    }, limit)
    child.stdout.on('data', (d) => chunks.push(d))
    child.on('error', () => { clearTimeout(timer); resolve({ state: 'none' }) })
    child.on('close', (code) => {
      clearTimeout(timer)
      resolve(code === 0 ? { state: 'ok', out: Buffer.concat(chunks).toString('utf8') } : { state: 'none' })
    })
  })
}

/** Does a process of this user have `text` on its command line? null = cannot tell. */
export async function processWith(text: string): Promise<boolean | null> {
  const r = await listProcesses('pgrep', ['-u', String(process.getuid?.() ?? -1), '-f', '--', text])
  return r.state === 'unknown' ? null : r.state === 'ok'
}

export const LISTING_HANGS = 'this computer did not list its running programs in time. '
  + 'Restarting the computer usually clears that; until then some checks here are skipped'
