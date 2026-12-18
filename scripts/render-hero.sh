#!/usr/bin/env bash
# Render docs/src/hero.html to docs/hero.png with headless Chrome.
set -euo pipefail
cd "$(dirname "$0")/.."

CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
PROFILE="$(mktemp -d)"
trap 'rm -rf -- "$PROFILE"' EXIT

"$CHROME" --headless --disable-gpu --hide-scrollbars --user-data-dir="$PROFILE" \
  --default-background-color=00000000 --window-size=1800,640 \
  --screenshot="$PWD/docs/hero.png" "file://$PWD/docs/src/hero.html" 2>/dev/null
echo "Wrote docs/hero.png"
