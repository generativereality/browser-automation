#!/usr/bin/env bash
# Install browser-automation: one native file, no Node, no npm.
#
#   curl -fsSL https://raw.githubusercontent.com/generativereality/browser-automation/master/install.sh | bash
#
# Downloads the release's file for this computer (macOS or Linux, arm64 or x64), checks it
# against the release's SHA256SUMS, and puts it in $BROWSER_AUTOMATION_INSTALL_DIR
# (default ~/.local/bin). BROWSER_AUTOMATION_VERSION=0.9.0 picks a version (default: latest).
# On Windows, download browser-automation-win32-<x64|arm64>.zip from the release page.
set -euo pipefail

repo=generativereality/browser-automation
dir=${BROWSER_AUTOMATION_INSTALL_DIR:-$HOME/.local/bin}
version=${BROWSER_AUTOMATION_VERSION:-}

case "$(uname -s)" in
  Darwin) os=darwin ;;
  Linux) os=linux ;;
  *) echo "Error: no release file for $(uname -s); on Windows download the .zip from https://github.com/$repo/releases" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) arch=arm64 ;;
  x86_64 | amd64) arch=x64 ;;
  *) echo "Error: no release file for $(uname -m)" >&2; exit 1 ;;
esac
asset="browser-automation-$os-$arch.tar.gz"
if [ -n "$version" ]; then
  base="https://github.com/$repo/releases/download/v${version#v}"
else
  base="https://github.com/$repo/releases/latest/download"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading ${asset}…"
curl -fsSL "$base/$asset" -o "$tmp/$asset"
curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS"

want=$(awk -v f="$asset" '$2 == f || $2 == "*"f { print $1 }' "$tmp/SHA256SUMS")
if command -v sha256sum >/dev/null; then
  got=$(sha256sum "$tmp/$asset" | awk '{ print $1 }')
else
  got=$(shasum -a 256 "$tmp/$asset" | awk '{ print $1 }')
fi
if [ -z "$want" ] || [ "$want" != "$got" ]; then
  echo "Error: $asset does not match the release's SHA256SUMS; nothing installed" >&2
  exit 1
fi

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$dir"
install -m 0755 "$tmp/browser-automation" "$dir/browser-automation"
echo "✓ $("$dir/browser-automation" --version) installed: $dir/browser-automation ($(du -h "$dir/browser-automation" | awk '{ print $1 }'))"

case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "  $dir is not on your PATH: add it, e.g. echo 'export PATH=\"$dir:\$PATH\"' >> ~/.zshrc" ;;
esac
echo ""
echo "Needs Google Chrome. Next:"
echo "  browser-automation launch     # start your automation Chrome (idempotent)"
echo "  browser-automation doctor     # verify"
