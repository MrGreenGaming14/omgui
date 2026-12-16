set -euo pipefail
archive="$RUNNER_TEMP/lean.tar.zst"
if [[ ! -f "$archive" ]]; then
  curl -fsSL --retry 3 https://github.com/leanprover/lean4/releases/download/v4.21.0/lean-4.21.0-linux.tar.zst -o "$archive"
fi
echo "455c6df09d5bd54d2a51b137939c47e2dda816d512ac789c4b3642c9bf98bde8  $archive" | sha256sum -c -
mkdir -p "$RUNNER_TEMP/lean"
tar --zstd -xf "$archive" --strip-components=1 -C "$RUNNER_TEMP/lean"
export PATH="$RUNNER_TEMP/lean/bin:$PATH"
