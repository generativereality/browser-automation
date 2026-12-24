import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { createHash } from 'node:crypto'
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { embedded } from './embedded.js'

/**
 * True when this process is a single-file executable built with
 * `bun build --compile` (scripts/build-binaries.sh). Its modules then live in
 * Bun's embedded filesystem — `/$bunfs/…` on macOS and Linux, `B:\~BUN\…` on
 * Windows — so there is no script beside it to run or read: `process.argv[1]`
 * names a file that only exists inside the binary, and `process.execPath` is
 * the binary itself.
 */
export function isCompiledBinary(): boolean {
  const main = (globalThis as { Bun?: { main?: unknown } }).Bun?.main
  return typeof main === 'string' && (main.startsWith('/$bunfs/') || /^[A-Za-z]:[\\/]~BUN[\\/]/.test(main))
}

/**
 * The command line that runs this same CLI again with `args`: the broker and
 * `launch --context` start themselves this way. From npm it is
 * `node dist/index.js …`; a compiled binary is its own interpreter and script,
 * so it is just `<binary> …`.
 */
export function selfCommand(args: string[]): { file: string; args: string[] } {
  return isCompiledBinary()
    ? { file: process.execPath, args }
    : { file: process.execPath, args: [process.argv[1], ...args] }
}

// dist/index.js -> package root. Works for both `npm link` (symlinked into the
// repo) and a real global install (the `files` array ships `scripts/`).
export function packageRoot(): string {
  return dirname(dirname(fileURLToPath(import.meta.url)))
}

export function launchScriptPath(): string {
  // A compiled binary carries the script inside it (src/binary.ts). bash needs
  // a real file, so it is written out once per content, next to the CLI's other
  // state, and reused after that.
  if (embedded.launchChrome !== undefined) return materialize('launch-chrome.sh', embedded.launchChrome)
  return join(packageRoot(), 'scripts', 'launch-chrome.sh')
}

function materialize(name: string, content: string): string {
  const hash = createHash('sha256').update(content).digest('hex').slice(0, 12)
  const dir = join(homedir(), '.browser-automation', 'bin-assets')
  const file = join(dir, `${hash}-${name}`)
  try {
    if (existsSync(file) && readFileSync(file, 'utf8') === content) return file
  } catch {}
  mkdirSync(dir, { recursive: true, mode: 0o700 })
  // Write then rename, so a parallel invocation never runs a half-written script.
  const tmp = `${file}.${process.pid}.tmp`
  writeFileSync(tmp, content, { mode: 0o700 })
  chmodSync(tmp, 0o700)
  renameSync(tmp, file)
  return file
}
