#!/usr/bin/env bash
# Rebuilds src/admin/ui/vendor/ from pinned npm releases. The output is committed and embedded
# in the binary, so the gateway needs no npm at build or run time and the admin CSP can stay
# script-src 'self' (no CDN). File names carry the version, so browsers may cache them for a
# year; after a bump, update the names in src/admin/mod.rs (ASSETS), index.html and
# playground.js. Bump a version here, rerun, review the diff, commit.
set -euo pipefail
DEEP_CHAT=2.5.1
SHOELACE=2.20.1
ESBUILD=0.25.12
out="$(cd "$(dirname "$0")/.." && pwd)/src/admin/ui/vendor"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rm -f "$out"/*.js "$out"/*.css
cd "$work"
npm init -y >/dev/null
npm install --silent --no-audit --no-fund \
  "deep-chat@$DEEP_CHAT" "@shoelace-style/shoelace@$SHOELACE" "esbuild@$ESBUILD"

# Only the Shoelace components the admin UI uses, as one ES module.
cat > shoelace-entry.js <<'JS'
import "@shoelace-style/shoelace/dist/components/alert/alert.js";
import "@shoelace-style/shoelace/dist/components/badge/badge.js";
import "@shoelace-style/shoelace/dist/components/button/button.js";
import "@shoelace-style/shoelace/dist/components/copy-button/copy-button.js";
import "@shoelace-style/shoelace/dist/components/details/details.js";
import "@shoelace-style/shoelace/dist/components/input/input.js";
import "@shoelace-style/shoelace/dist/components/option/option.js";
import "@shoelace-style/shoelace/dist/components/radio-button/radio-button.js";
import "@shoelace-style/shoelace/dist/components/radio-group/radio-group.js";
import "@shoelace-style/shoelace/dist/components/select/select.js";
import "@shoelace-style/shoelace/dist/components/spinner/spinner.js";
import "@shoelace-style/shoelace/dist/components/switch/switch.js";
import "@shoelace-style/shoelace/dist/components/tab/tab.js";
import "@shoelace-style/shoelace/dist/components/tab-group/tab-group.js";
import "@shoelace-style/shoelace/dist/components/tab-panel/tab-panel.js";
import "@shoelace-style/shoelace/dist/components/textarea/textarea.js";
JS
npx esbuild shoelace-entry.js --bundle --format=esm --minify --legal-comments=eof \
  --outfile="$out/shoelace-$SHOELACE.js" --log-level=warning
cat node_modules/@shoelace-style/shoelace/dist/themes/light.css \
    node_modules/@shoelace-style/shoelace/dist/themes/dark.css > "$out/shoelace-$SHOELACE.css"
cp node_modules/deep-chat/dist/deepChat.bundle.js "$out/deep-chat-$DEEP_CHAT.js"

{
  echo "deep-chat $DEEP_CHAT (MIT) https://github.com/OvidijusParsiunas/deep-chat"
  echo "@shoelace-style/shoelace $SHOELACE (MIT) https://github.com/shoelace-style/shoelace"
  echo "Built by scripts/vendor-ui.sh with esbuild $ESBUILD."
  echo
  echo "==== deep-chat LICENSE"; cat node_modules/deep-chat/LICENSE
  echo; echo "==== @shoelace-style/shoelace LICENSE"; cat node_modules/@shoelace-style/shoelace/LICENSE.md
} > "$out/LICENSES.txt"
ls -la "$out"
