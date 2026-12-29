#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
export WRANGLER_SEND_METRICS=false WRANGLER_HIDE_BANNER=true
if [[ ! -x node_modules/.bin/wrangler ]]; then npm ci --no-audit --no-fund; fi
if node_modules/.bin/wrangler whoami | grep -qi 'not authenticated'; then
  node_modules/.bin/wrangler login
fi
node deploy.mjs
