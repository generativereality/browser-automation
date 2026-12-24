// Entry point for the single-file executables (scripts/build-binaries.sh,
// `bun build --compile`). The npm build starts from src/index.ts and never
// sees this file.
//
// Everything the CLI reads from beside the package is embedded here, before the
// CLI is loaded: the dynamic import below runs only after `embedded` is filled.
import launchChrome from '../scripts/launch-chrome.sh' with { type: 'text' }
import { embedded } from './core/embedded.js'

embedded.launchChrome = launchChrome
await import('./index.js')
