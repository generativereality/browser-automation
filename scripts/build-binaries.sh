#!/usr/bin/env bash
# Build the CLI into one self-contained executable per platform with
# `bun build --compile`: no Node and no npm needed to run it, so an app can ship
# the file instead of installing the npm package.
#
#   scripts/build-binaries.sh                 # every target, into dist-bin/
#   scripts/build-binaries.sh darwin-arm64    # only the named target(s)
#
# Targets: darwin-arm64 darwin-x64 linux-x64 linux-arm64 windows-x64.
# Output: dist-bin/browser-automation-<target>[.exe]. Needs bun (https://bun.sh).
#
# The entry point is src/binary.ts, which embeds the files the npm package reads
# from beside itself (scripts/launch-chrome.sh). The npm build (tsdown,
# dist/index.js) is separate and unchanged.
set -euo pipefail

cd "$(dirname "$0")/.."
command -v bun >/dev/null || { echo "Error: bun is not installed (https://bun.sh)" >&2; exit 1; }

OUT=dist-bin
ALL=(darwin-arm64 darwin-x64 linux-x64 linux-arm64 windows-x64)
TARGETS=("$@")
[ ${#TARGETS[@]} -gt 0 ] || TARGETS=("${ALL[@]}")

mkdir -p "$OUT"
# bun 1.3 leaves a copy of each macOS build in the working directory as
# .<hash>-00000000.bun-build (about 60 MB each, dated like the bun runtime, not
# now). Remove the ones this run made, and only those.
leftovers() { find . -maxdepth 1 -name '.*.bun-build' | sort; }
before=$(leftovers)
trap 'comm -13 <(printf "%s\n" "$before") <(leftovers) | while read -r f; do [ -n "$f" ] && rm -f "$f"; done' EXIT
for t in "${TARGETS[@]}"; do
  case " ${ALL[*]} " in *" $t "*) ;; *) echo "Error: unknown target $t (one of: ${ALL[*]})" >&2; exit 1 ;; esac
  file="$OUT/browser-automation-$t"
  [[ $t == windows-* ]] && file="$file.exe"
  # Measured on darwin-arm64 (bun 1.3.11): --minify is the smallest build
  # (61.5 MB vs 61.8 MB without). --sourcemap=none came out larger (62.2 MB).
  # --bytecode (needs --format=esm) adds 3.7 MB to save about 50 ms a start,
  # so it stays off. Almost all of the size is the Bun runtime itself.
  # darwin-x64 is for Intel Macs. Under Rosetta it prints "CPU lacks AVX
  # support" on every run (bun's darwin-x64 "baseline" runtime is the same
  # file), so Apple silicon wants darwin-arm64.
  bun build --compile --minify --target="bun-$t" src/binary.ts --outfile "$file" >/dev/null
  bytes=$(wc -c <"$file" | tr -d ' ')
  printf '%-14s %10d bytes  %6.1f MB  %s\n' "$t" "$bytes" "$(echo "$bytes / 1048576" | bc -l)" "$file"
done
