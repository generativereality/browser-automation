// Keep credentials out of what this CLI prints.
//
// Everything a command prints goes into an agent's session, its transcript and
// the model provider's traffic. A page can show a credential — an API key on a
// settings page, a token in a URL, a password in a support ticket — and `read`,
// `snapshot`, `eval` or `network` would carry it there. This masks what looks
// like one before it is printed: `[redacted: <kind>]`.
//
// What it can't promise: a password written in plain words in an ordinary
// sentence is not caught, and a harmless string shaped like a key is masked
// too. It reduces accidental reading; it is not a guarantee. Screenshots are
// pixels and are not touched.
//
// On by default. BROWSER_AUTOMATION_SCRUB=off turns it off, for a person
// debugging their own page, except in a guarded login context (`context guard`),
// where it is always on.

import { loadContextRecord } from './context-store.js'

interface Rule { kind: string; re: RegExp; keep?: number }

const RULES: Rule[] = [
  { kind: 'private key', re: /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g },
  { kind: 'AWS access key', re: /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g },
  { kind: 'GitHub token', re: /\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})\b/g },
  { kind: 'Slack token', re: /\bxox[abposr]-[A-Za-z0-9-]{10,}\b/g },
  { kind: 'Stripe key', re: /\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b|\bwhsec_[A-Za-z0-9]{16,}\b/g },
  { kind: 'Google API key', re: /\bAIza[0-9A-Za-z_-]{35}\b/g },
  { kind: 'JSON Web Token', re: /\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b/g },
  // The label is kept, so the reader still sees what was there.
  { kind: 'bearer token', re: /(\bBearer\s+)[A-Za-z0-9._~+/=-]{20,}/gi, keep: 1 },
  {
    kind: 'labelled secret',
    re: /(\b(?:password|passwd|pwd|secret|client[_ -]?secret|api[_ -]?key|access[_ -]?token|auth[_ -]?token|token)\b["']?\s*[:=]\s*["']?)([^\s"'<>,;]{8,})/gi,
    keep: 1,
  },
]

export function scrubbingOn(env: NodeJS.ProcessEnv = process.env): boolean {
  if ((env.BROWSER_AUTOMATION_SCRUB ?? '').toLowerCase() !== 'off') return true
  return inGuardedContext(env)
}

// Which context a command drives is decided after this process starts
// (commands/index.ts sets BROWSER_AUTOMATION_CONTEXT), so this is asked at each
// write, and the answer kept per context name.
const guardedByName = new Map<string, boolean>()
function inGuardedContext(env: NodeJS.ProcessEnv): boolean {
  const name = env.BROWSER_AUTOMATION_CONTEXT
  if (!name) return false
  let g = guardedByName.get(name)
  if (g === undefined) { g = loadContextRecord(name)?.guarded === true; guardedByName.set(name, g) }
  return g
}

/** Mask what looks like a credential in `text`. */
export function scrub(text: string): string {
  let out = text
  for (const r of RULES) {
    out = out.replace(r.re, (...m: any[]) => (r.keep ? `${m[1]}[redacted: ${r.kind}]` : `[redacted: ${r.kind}]`))
  }
  return out
}

/**
 * Scrub everything this process writes to stdout and stderr, for commands that
 * print page content. One place, so a new command or a new log line cannot
 * forget it.
 */
export function scrubProcessOutput(): void {
  for (const stream of [process.stdout, process.stderr]) {
    const write = stream.write.bind(stream) as (...a: any[]) => boolean
    ;(stream as any).write = (chunk: any, ...rest: any[]) => {
      if (!scrubbingOn()) return write(chunk, ...rest)
      if (typeof chunk === 'string') return write(scrub(chunk), ...rest)
      if (chunk instanceof Uint8Array) return write(scrub(Buffer.from(chunk).toString('utf8')), ...rest)
      return write(chunk, ...rest)
    }
  }
}

/** Run in a page: the non-empty values of its password fields, its frames' too where reachable. */
export const PASSWORD_VALUES_EXPR = `(() => {
  const out = []
  const walk = (doc) => {
    try {
      for (const el of doc.querySelectorAll('input[type=password i]')) if (el.value) out.push(String(el.value))
      for (const f of doc.querySelectorAll('iframe')) { try { if (f.contentDocument) walk(f.contentDocument) } catch {} }
    } catch {}
  }
  walk(document)
  return out
})()`

/** Replace each of `values` (four characters or longer) in `text` with a mark. */
export function maskValues(text: string, values: unknown[]): string {
  let out = text
  for (const v of values) {
    if (typeof v !== 'string' || v.length < 4) continue
    out = out.split(v).join('[redacted: password field]')
    const json = JSON.stringify(v).slice(1, -1)
    if (json !== v) out = out.split(json).join('[redacted: password field]')
  }
  return out
}
