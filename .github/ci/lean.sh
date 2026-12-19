set -euo pipefail
archive="$RUNNER_TEMP/lean.tar.zst"
pins="$(dirname "${BASH_SOURCE[0]}")/../../tooling/toolchains.json"
if [[ ! -f "$archive" ]]; then
  url=$(jq -er '.lean as $v | .leanUrl | gsub("\\{version\\}"; $v)' "$pins")
  curl -fsSL --proto '=https' --connect-timeout 15 --max-time 180 --retry 2 --retry-max-time 370 "$url" -o "$archive"
fi
echo "$(jq -er .linuxX64Sha256.lean "$pins")  $archive" | sha256sum -c -
mkdir -p "$RUNNER_TEMP/lean"
tar --zstd -xf "$archive" --strip-components=1 -C "$RUNNER_TEMP/lean"
export PATH="$RUNNER_TEMP/lean/bin:$PATH"
