#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."
if (( $# > 1 )); then
  printf 'Usage: bash experiments/astryx-workspace/run.sh [output-directory]\n' >&2
  exit 2
fi
out=${1:-$(mktemp -d "${TMPDIR:-/tmp}/omgui-astryx-workspace.XXXXXXXX")}
mkdir -p -- "$out"
export ASTRYX_SPIKE_OUTPUT=$(cd -- "$out" && pwd -P)
node experiments/astryx-workspace/build.mjs "$ASTRYX_SPIKE_OUTPUT"
if command -v npx >/dev/null; then
  npx --offline --no-install astryx doctor --built "$ASTRYX_SPIKE_OUTPUT/workspace.html"
else
  node_modules/.bin/astryx doctor --built "$ASTRYX_SPIKE_OUTPUT/workspace.html"
fi
cargo test --locked --offline --profile ci -p omgui-surfaces --lib \
  browser::astryx_workspace::astryx_workspace_exercise -- --ignored --exact --nocapture
(
  cd -- "$ASTRYX_SPIKE_OUTPUT"
  sha256sum workspace.html astryx-*.png chromium-ax-tree.json stream-timing.json > SHA256SUMS
)
