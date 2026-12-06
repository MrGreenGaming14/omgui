#!/usr/bin/env bash
# Run stage-release.sh's cargo build in the background across workflow steps,
# so warm-package.yml can set up Go while Rust compiles (warm candidate only).
#
# Usage: bash scripts/warm-package.sh start|wait
#
# start  launch `cargo build --locked --profile ci -p omgui -p omgui-sandbox-stub`
#        (stage-release.sh's ci-profile command, plus --timings) detached, all
#        output to a log; returns immediately
# wait   block until it exits, print its log, exit with its status
#
# Only warms target/: stage-release.sh still runs its own cargo build, which
# rebuilds anything this one left stale or failed to build.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

dir="${RUNNER_TEMP:?}/warm-package"
log="$dir/cargo.log"
rc="$dir/cargo.rc"
pidf="$dir/cargo.pid"

case "${1:-}" in
  start)
    rm -rf "$dir"
    mkdir -p "$dir"
    # No inherited stdio: the runner must not wait on this step's pipes.
    (
      start=$(date +%s)
      set +e
      cargo build --locked --profile ci -p omgui -p omgui-sandbox-stub --timings
      status=$?
      echo "warm-package: cargo build exited $status after $(($(date +%s) - start)) s"
      echo "$status" > "$rc.tmp" && mv "$rc.tmp" "$rc"
    ) > "$log" 2>&1 < /dev/null &
    echo $! > "$pidf"
    echo "warm-package: cargo build started in the background (pid $!)"
    ;;
  wait)
    [[ -f $pidf ]] || { echo "::error::warm-package: background build was never started" >&2; exit 2; }
    pid=$(cat "$pidf")
    start=$(date +%s)
    while [[ ! -f $rc ]]; do
      if ! kill -0 "$pid" 2> /dev/null && [[ ! -f $rc ]]; then
        cat "$log"
        echo "::error::warm-package: background cargo build died without a status" >&2
        exit 1
      fi
      sleep 1
    done
    cat "$log"
    echo "warm-package: waited $(($(date +%s) - start)) s for the background build"
    status=$(cat "$rc")
    if [[ $status != 0 ]]; then
      echo "::error::warm-package: cargo build failed ($status)" >&2
    fi
    exit "$status"
    ;;
  *)
    echo "usage: $0 start|wait" >&2
    exit 2
    ;;
esac
