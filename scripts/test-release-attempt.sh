#!/usr/bin/env bash
# Offline fixture for scripts/check-release-attempt.sh. Uses disposable
# directories and never contacts GitHub or publishes a release.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
check="$root/scripts/check-release-attempt.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail() {
  echo "test-release-attempt: $*" >&2
  exit 1
}

make_artifact() {
  local artifacts="$1" attempt="$2" platform="$3" marker="$4"
  local dir="$artifacts/omgui-release-$platform-$attempt"
  mkdir -p "$dir"
  printf 'archive-%s-%s-%s\n' "$platform" "$attempt" "$marker" > "$dir/omgui-$platform.tar.gz"
  (cd "$dir" && sha256sum "omgui-$platform.tar.gz" > "omgui-$platform.tar.gz.sha256")
}

run_check() {
  local artifacts="$1" dist="$2" attempt="$3" run_id="$4" summary="$5"
  : > "$summary"
  set +e
  output="$(GITHUB_RUN_ATTEMPT="$attempt" GITHUB_RUN_ID="$run_id" \
    GITHUB_STEP_SUMMARY="$summary" bash "$check" "$artifacts" "$dist" 2>&1)"
  status=$?
  set -e
}

assert_contains() {
  local file="$1" text="$2" message="$3"
  grep -Fq -- "$text" "$file" || fail "$message (missing '$text' in $file)"
}

run_id=49065387588

# One platform was rerun alone: attempt 2 has Linux, while Windows exists only
# in attempt 1 and must not be selected.
case_dir="$tmp/one-platform"
make_artifact "$case_dir/artifacts" 1 windows-x64 earlier
make_artifact "$case_dir/artifacts" 2 linux-x64 current
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "one-platform retry must fail"
assert_contains "$case_dir/summary" "missing **Windows x64**" "one-platform retry names the missing platform"
assert_contains "$case_dir/summary" 'omgui-release-windows-x64-2/omgui-windows-x64.tar.gz' "one-platform retry names the missing archive"
assert_contains "$case_dir/summary" "gh run rerun $run_id" "one-platform retry gives the rerun command"
assert_contains "$case_dir/summary" "all jobs" "one-platform retry asks for all jobs"
[[ ! -e "$case_dir/dist" ]] || fail "one-platform retry must not stage any files"
echo "ok - one-platform retry stops before attestation with recovery guidance"

# Publisher-only retry: attempt 2 has no package artifacts at all; attempt 1's
# complete pair is present but must be ignored.
case_dir="$tmp/publisher-only"
make_artifact "$case_dir/artifacts" 1 linux-x64 earlier
make_artifact "$case_dir/artifacts" 1 windows-x64 earlier
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "publisher-only retry must fail"
assert_contains "$case_dir/summary" "missing **Linux x64 Windows x64**" "publisher-only retry names both platforms"
assert_contains "$case_dir/summary" "gh run rerun $run_id" "publisher-only retry gives the rerun command"
assert_contains "$case_dir/summary" "all jobs" "publisher-only retry asks for all jobs"
[[ ! -e "$case_dir/dist" ]] || fail "publisher-only retry must not stage any files"
echo "ok - publisher-only retry stops before attestation with recovery guidance"

# Complete same-attempt control: both attempt 2 platforms exist and are staged
# even though an earlier complete pair is also present.
case_dir="$tmp/complete"
make_artifact "$case_dir/artifacts" 1 linux-x64 earlier
make_artifact "$case_dir/artifacts" 1 windows-x64 earlier
make_artifact "$case_dir/artifacts" 2 linux-x64 current
make_artifact "$case_dir/artifacts" 2 windows-x64 current
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -eq 0 ]] || fail "complete same-attempt control must pass: $output"
for platform in linux-x64 windows-x64; do
  archive="$case_dir/dist/omgui-$platform.tar.gz"
  sidecar="$archive.sha256"
  [[ -f "$archive" && -f "$sidecar" ]] || fail "complete control did not stage $platform files"
  [[ "$(cat "$archive")" == "archive-$platform-2-current" ]] || fail "complete control staged the wrong $platform archive bytes"
  (cd "$case_dir/dist" && sha256sum --check "omgui-$platform.tar.gz.sha256" >/dev/null) ||
    fail "complete control staged an invalid $platform checksum sidecar"
done
echo "ok - complete same-attempt pair is staged for checksum and attestation"

# Earlier attempt bytes, including flat files that look like current package
# names, are ignored when the current attempt is incomplete.
case_dir="$tmp/earlier-bytes"
make_artifact "$case_dir/artifacts" 1 linux-x64 earlier
make_artifact "$case_dir/artifacts" 1 windows-x64 earlier
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-linux-x64.tar.gz"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-linux-x64.tar.gz.sha256"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-windows-x64.tar.gz"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-windows-x64.tar.gz.sha256"
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "earlier attempt bytes must not complete attempt 2"
assert_contains "$case_dir/summary" "missing **Linux x64 Windows x64**" "earlier bytes do not satisfy the current attempt"
[[ ! -e "$case_dir/dist" ]] || fail "earlier attempt bytes must not be staged"
echo "ok - earlier attempt bytes are ignored"

echo "release attempt checks passed"
