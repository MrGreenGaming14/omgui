#!/usr/bin/env bash
# Report sccache hit rates for this CI job (#657): human table into the job
# summary, JSON into target/sccache-stats.json for the uploaded artifact.
set -euo pipefail

mkdir -p target
sccache --show-stats --stats-format=json > target/sccache-stats.json
{
  echo "### sccache ($RUNNER_OS)"
  echo '```'
  sccache --show-stats
  echo '```'
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
