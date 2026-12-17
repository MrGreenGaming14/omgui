#!/usr/bin/env bash
set -euo pipefail

{
  echo "### sccache ($RUNNER_OS)"
  echo '```'
  sccache --show-stats
  echo '```'
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
