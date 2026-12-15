// Files a single-file binary carries inside itself, which an npm install reads
// from beside the package instead. Filled in by src/binary.ts, the entry point
// `bun build --compile` starts from; empty under Node.
export const embedded: { launchChrome?: string } = {}
