#!/usr/bin/env bash
set -euo pipefail

artifacts="${1:-artifacts}"
dist="${2:-dist}"
attempt="${GITHUB_RUN_ATTEMPT:-}"
run_id="${GITHUB_RUN_ID:-}"
script_dir="$(cd "$(dirname "$0")" && pwd)"
sbom_script="$script_dir/sbom.py"

if [[ -z "$attempt" || -z "$run_id" ]]; then
  echo "check-release-attempt: GITHUB_RUN_ATTEMPT and GITHUB_RUN_ID are required" >&2
  exit 2
fi
if ! [[ "$attempt" =~ ^[0-9]+$ ]]; then
  echo "check-release-attempt: GITHUB_RUN_ATTEMPT must be a number (got '$attempt')" >&2
  exit 2
fi

platforms=(linux-x64 windows-x64)
declare -A labels=([linux-x64]="Linux x64" [windows-x64]="Windows x64")
missing_platforms=()
missing_files=()

for platform in "${platforms[@]}"; do
  artifact="omgui-release-$platform-$attempt"
  archive="omgui-$platform.tar.gz"
  platform_missing=0
  for file in "$archive" "$archive.sha256" "$archive.sbom.json"; do
    if [[ ! -f "$artifacts/$artifact/$file" ]]; then
      missing_files+=("$artifact/$file")
      platform_missing=1
    fi
  done
  if ((platform_missing)); then
    missing_platforms+=("${labels[$platform]}")
  fi
done

emit_summary() {
  printf '%s\n' "$1"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf '%s\n' "$1" >> "$GITHUB_STEP_SUMMARY"
  fi
}

if (( ${#missing_platforms[@]} > 0 )); then
  summary="$(cat <<EOF
## Release artifacts incomplete for attempt $attempt

Run \`$run_id\`, attempt \`$attempt\`: missing **${missing_platforms[*]}**.

Missing package files:
$(printf -- '- `%s`\n' "${missing_files[@]}")

Nothing was attested or published. Artifacts from earlier attempts are not used.

Rerun **all jobs** for this run so both platforms build in the same attempt:

\`\`\`bash
gh run rerun $run_id
\`\`\`

Do not rerun only failed jobs or a single package job: a partial rerun creates a new attempt without the other platform's artifact. If this version is already published, do not replace its bytes; publish a corrected higher version instead.
EOF
)"
  emit_summary "$summary"
  echo "::error::Missing release package files for ${missing_platforms[*]} in attempt $attempt; rerun all jobs with: gh run rerun $run_id" >&2
  exit 1
fi

python_bin="${PYTHON:-python3}"
if ! "$python_bin" -c 'import sys' >/dev/null 2>&1; then
  python_bin=python
fi
if ! "$python_bin" -c 'import sys' >/dev/null 2>&1; then
  echo "check-release-attempt: python is required to validate release SBOMs" >&2
  exit 2
fi

invalid_platforms=()
invalid_details=()
for platform in "${platforms[@]}"; do
  artifact="$artifacts/omgui-release-$platform-$attempt"
  archive="omgui-$platform.tar.gz"
  if ! detail="$("$python_bin" "$sbom_script" verify \
      --platform "$platform" \
      --archive "$artifact/$archive" \
      --sbom "$artifact/$archive.sbom.json" \
      --sidecar "$artifact/$archive.sha256" \
      --run-id "$run_id" \
      --run-attempt "$attempt" 2>&1)"; then
    detail="${detail:-validation failed}"
    invalid_platforms+=("${labels[$platform]}")
    invalid_details+=("${labels[$platform]}: ${detail//$'\n'/; }")
  fi
done

if (( ${#invalid_platforms[@]} > 0 )); then
  summary="$(cat <<EOF
## Release artifacts invalid for attempt $attempt

Run \`$run_id\`, attempt \`$attempt\`: **${invalid_platforms[*]}** failed SBOM and digest validation.

Validation errors:
$(printf -- '- %s\n' "${invalid_details[@]}")

Nothing was attested or published. Artifacts from earlier attempts are not used.

Rerun **all jobs** for this run so both platforms build in the same attempt:

\`\`\`bash
gh run rerun $run_id
\`\`\`

Do not rerun only failed jobs or a single package job: a partial rerun creates a new attempt without the other platform's artifact. If this version is already published, do not replace its bytes; publish a corrected higher version instead.
EOF
)"
  emit_summary "$summary"
  echo "::error::Invalid release SBOM or digest for ${invalid_platforms[*]} in attempt $attempt; rerun all jobs with: gh run rerun $run_id" >&2
  exit 1
fi

mkdir -p "$dist"
for platform in "${platforms[@]}"; do
  artifact="$artifacts/omgui-release-$platform-$attempt"
  archive="omgui-$platform.tar.gz"
  cp "$artifact/$archive" "$dist/$archive"
  cp "$artifact/$archive.sha256" "$dist/$archive.sha256"
  cp "$artifact/$archive.sbom.json" "$dist/$archive.sbom.json"
done

emit_summary "Release artifacts complete for attempt $attempt: Linux x64, Windows x64."
