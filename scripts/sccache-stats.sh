#!/usr/bin/env bash
# Report sccache hit rates for this CI job (#657) in the job summary.
set -euo pipefail

{
  echo "### sccache ($RUNNER_OS)"
  echo '```'
  sccache --show-stats
  echo '```'
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
