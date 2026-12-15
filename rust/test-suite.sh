#!/usr/bin/env bash
# Run the repo's test suite (test/*.test.mjs) against the Rust binary.
#
#   rust/test-suite.sh                      # builds target/release/browser-automation if missing
#   rust/test-suite.sh path/to/binary       # any build of it
#   rust/test-suite.sh '' --test-name-pattern=broker   # extra args go to `node --test`
#
# The tests start the CLI as `spawn(process.execPath, [CLI, …])` (node running
# dist/index.js). A temporary copy of test/ has every such call pointed at the
# binary instead, and test/binary.test.mjs gets it as BA_BINARY. Nothing in the
# checkout is changed. Needs node (the tests are node:test files), not npm.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
bin=${1:-}
[ $# -gt 0 ] && shift
if [ -z "$bin" ]; then
  bin="$here/target/release/browser-automation"
  [ -x "$bin" ] || (cd "$here" && cargo build --release)
fi
bin="$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")"
[ -x "$bin" ] || { echo "Error: $bin is not an executable" >&2; exit 1; }

# Under /tmp: some tests put a Unix socket under the copy's home, and macOS caps
# socket paths at 104 bytes.
tmp=$(mktemp -d /tmp/ba-rs-suite.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
cp -R "$root/test" "$root/scripts" "$root/package.json" "$tmp/"
mkdir -p "$tmp/dist"
n=0
for f in "$tmp"/test/*.test.mjs; do
  c=$(grep -c 'process\.execPath, \[CLI, ' "$f" || true)
  n=$((n + c))
  perl -pi -e 's/process\.execPath, \[CLI, /process.env.BA_RS_BIN, [/g' "$f"
done
echo "Pointed $n CLI spawns at $bin" >&2
cd "$tmp"
BA_RS_BIN="$bin" BA_BINARY="$bin" node --test "$@" "test/**/*.test.mjs"
