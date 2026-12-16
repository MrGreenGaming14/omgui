#!/usr/bin/env bash
set -euo pipefail

check="$(cd "$(dirname "$0")" && pwd)/check-release-attempt.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail() {
  echo "test-release-attempt: $*" >&2
  exit 1
}

make_artifact() {
  local artifacts="$1" attempt="$2" platform="$3" marker="$4"
  local dir="$artifacts/omgui-release-$platform-$attempt"
  local payload="$dir/payload"
  local archive="omgui-$platform.tar.gz"
  local sbom="$archive.sbom.json"
  local archive_sha file_sha
  mkdir -p "$payload"
  printf 'archive-%s-%s-%s\n' "$platform" "$attempt" "$marker" > "$payload/payload.txt"
  (cd "$payload" && tar -czf "../$archive" payload.txt)
  rm -rf "$payload"
  (cd "$dir" && sha256sum "$archive" > "$archive.sha256")
  archive_sha="$(cd "$dir" && sha256sum "$archive" | cut -d' ' -f1)"
  file_sha="$(cd "$dir" && tar -xOzf "$archive" payload.txt | sha256sum | cut -d' ' -f1)"
  cat > "$dir/$sbom" <<EOF
{
  "bomFormat": "CycloneDX",
  "specVersion": "1.5",
  "serialNumber": "urn:uuid:00000000-0000-5000-8000-000000000000",
  "version": 1,
  "metadata": {
    "component": {
      "type": "application",
      "bom-ref": "omgui@0.1.0?platform=$platform",
      "name": "omgui",
      "version": "0.1.0",
      "hashes": [{"alg": "SHA-256", "content": "$archive_sha"}],
      "properties": [
        {"name": "omgui:platform", "value": "$platform"},
        {"name": "omgui:archive:filename", "value": "$archive"},
        {"name": "omgui:archive:sha256", "value": "$archive_sha"}
      ]
    },
    "properties": [
      {"name": "omgui:platform", "value": "$platform"},
      {"name": "omgui:archive:filename", "value": "$archive"},
      {"name": "omgui:archive:sha256", "value": "$archive_sha"},
      {"name": "omgui:provenance:run-attempt", "value": "$attempt"},
      {"name": "omgui:provenance:run-id", "value": "$run_id"}
    ]
  },
  "components": [
    {
      "type": "file",
      "bom-ref": "file:payload.txt",
      "name": "payload.txt",
      "hashes": [{"alg": "SHA-256", "content": "$file_sha"}],
      "properties": [{"name": "omgui:packaged-file", "value": "true"}]
    }
  ]
}
EOF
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

case_dir="$tmp/missing-sbom"
make_artifact "$case_dir/artifacts" 2 linux-x64 current
make_artifact "$case_dir/artifacts" 2 windows-x64 current
rm "$case_dir/artifacts/omgui-release-linux-x64-2/omgui-linux-x64.tar.gz.sbom.json"
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "missing SBOM must fail"
assert_contains "$case_dir/summary" "missing **Linux x64**" "missing SBOM names the platform"
assert_contains "$case_dir/summary" 'omgui-release-linux-x64-2/omgui-linux-x64.tar.gz.sbom.json' "missing SBOM names the file"
[[ ! -e "$case_dir/dist" ]] || fail "missing SBOM must not stage any files"
echo "ok - missing same-attempt SBOM stops before attestation"

case_dir="$tmp/mismatched-sbom"
make_artifact "$case_dir/artifacts" 2 linux-x64 current
make_artifact "$case_dir/artifacts" 2 windows-x64 current
sbom_file="$case_dir/artifacts/omgui-release-linux-x64-2/omgui-linux-x64.tar.gz.sbom.json"
sed -i 's/"omgui:archive:sha256", "value": "[0-9a-f]\{64\}"/"omgui:archive:sha256", "value": "0000000000000000000000000000000000000000000000000000000000000000"/' "$sbom_file"
grep -Fq '0000000000000000000000000000000000000000000000000000000000000000' "$sbom_file" || fail "SBOM fixture tamper failed"
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "mismatched SBOM digest must fail"
assert_contains "$case_dir/summary" "Release artifacts invalid for attempt 2" "mismatched SBOM reports invalid attempt"
assert_contains "$case_dir/summary" "Linux x64" "mismatched SBOM names the platform"
assert_contains "$case_dir/summary" "SBOM archive digest does not match" "mismatched SBOM reports the digest error"
[[ ! -e "$case_dir/dist" ]] || fail "mismatched SBOM must not stage any files"
echo "ok - mismatched SBOM archive digest stops before attestation"

case_dir="$tmp/missing-provenance"
make_artifact "$case_dir/artifacts" 2 linux-x64 current
make_artifact "$case_dir/artifacts" 2 windows-x64 current
sbom_file="$case_dir/artifacts/omgui-release-linux-x64-2/omgui-linux-x64.tar.gz.sbom.json"
sed -i '/"name": "omgui:provenance:run-attempt"/d' "$sbom_file"
if grep -Fq '"name": "omgui:provenance:run-attempt"' "$sbom_file"; then
  fail "SBOM fixture provenance removal failed"
fi
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "missing SBOM provenance must fail"
assert_contains "$case_dir/summary" "Release artifacts invalid for attempt 2" "missing provenance reports invalid attempt"
assert_contains "$case_dir/summary" "Linux x64" "missing provenance names the platform"
assert_contains "$case_dir/summary" "omgui:provenance:run-attempt is missing" "missing provenance reports the missing property"
[[ ! -e "$case_dir/dist" ]] || fail "missing provenance must not stage any files"
echo "ok - missing SBOM provenance stops before attestation"

case_dir="$tmp/mismatched-sidecar"
make_artifact "$case_dir/artifacts" 2 linux-x64 current
make_artifact "$case_dir/artifacts" 2 windows-x64 current
sidecar="$case_dir/artifacts/omgui-release-windows-x64-2/omgui-windows-x64.tar.gz.sha256"
printf '%064d  omgui-windows-x64.tar.gz\n' 0 > "$sidecar"
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "mismatched checksum sidecar must fail"
assert_contains "$case_dir/summary" "Release artifacts invalid for attempt 2" "mismatched sidecar reports invalid attempt"
assert_contains "$case_dir/summary" "Windows x64" "mismatched sidecar names the platform"
assert_contains "$case_dir/summary" "sidecar digest mismatch" "mismatched sidecar reports the checksum error"
[[ ! -e "$case_dir/dist" ]] || fail "mismatched sidecar must not stage any files"
echo "ok - mismatched checksum sidecar stops before attestation"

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
  sbom_file="$archive.sbom.json"
  [[ -f "$archive" && -f "$sidecar" && -f "$sbom_file" ]] || fail "complete control did not stage $platform files"
  [[ "$(tar -xOzf "$archive" payload.txt)" == "archive-$platform-2-current" ]] || fail "complete control staged the wrong $platform archive bytes"
  (cd "$case_dir/dist" && sha256sum --check "omgui-$platform.tar.gz.sha256" >/dev/null) ||
    fail "complete control staged an invalid $platform checksum sidecar"
done
echo "ok - complete same-attempt pair is staged for checksum and attestation"

case_dir="$tmp/earlier-bytes"
make_artifact "$case_dir/artifacts" 1 linux-x64 earlier
make_artifact "$case_dir/artifacts" 1 windows-x64 earlier
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-linux-x64.tar.gz"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-linux-x64.tar.gz.sha256"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-linux-x64.tar.gz.sbom.json"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-windows-x64.tar.gz"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-windows-x64.tar.gz.sha256"
printf 'flat-earlier\n' > "$case_dir/artifacts/omgui-windows-x64.tar.gz.sbom.json"
run_check "$case_dir/artifacts" "$case_dir/dist" 2 "$run_id" "$case_dir/summary"
[[ "$status" -ne 0 ]] || fail "earlier attempt bytes must not complete attempt 2"
assert_contains "$case_dir/summary" "missing **Linux x64 Windows x64**" "earlier bytes do not satisfy the current attempt"
[[ ! -e "$case_dir/dist" ]] || fail "earlier attempt bytes must not be staged"
echo "ok - earlier attempt bytes are ignored"

echo "release attempt checks passed"
