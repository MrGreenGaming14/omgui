#!/usr/bin/env bash
# Check that this workflow attempt contains the exact Linux x64 and Windows x64
# release package files before checksum, attestation and publication. Earlier
# attempts are never selected.
#
# Usage: bash scripts/check-release-attempt.sh [ARTIFACTS_DIR] [DIST_DIR]
# Environment:
#   GITHUB_RUN_ATTEMPT  current workflow attempt (required)
#   GITHUB_RUN_ID       current workflow run ID for the recovery command (required)
#   GITHUB_STEP_SUMMARY optional job summary path
set -euo pipefail

artifacts="${1:-artifacts}"
dist="${2:-dist}"
attempt="${GITHUB_RUN_ATTEMPT:-}"
run_id="${GITHUB_RUN_ID:-}"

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
  for file in "$archive" "$archive.sha256"; do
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

mkdir -p "$dist"
for platform in "${platforms[@]}"; do
  artifact="$artifacts/omgui-release-$platform-$attempt"
  archive="omgui-$platform.tar.gz"
  cp "$artifact/$archive" "$dist/$archive"
  cp "$artifact/$archive.sha256" "$dist/$archive.sha256"
done

emit_summary "Release artifacts complete for attempt $attempt: Linux x64, Windows x64."
