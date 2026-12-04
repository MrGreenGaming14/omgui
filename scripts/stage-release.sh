#!/usr/bin/env bash
# Stage the desktop release payload: omgui + omgui-sandbox-stub + the
# production omgui-netd as one upstream-compatible tar.gz archive whose top
# level is exactly the three executables. crates/omgui-updater unpacks app
# archives with strip=0; the app resolves omgui-sandbox-stub and omgui-netd
# next to its own executable, so they travel together in one payload.
#
# Nothing is published here: no signing, no GitHub release, and no updater
# install semantics are touched.
#
# Usage: bash scripts/stage-release.sh
#
# Environment:
#   OMGUI_RELEASE_PROFILE    cargo profile: "release" (default) or "ci"
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

profile="${OMGUI_RELEASE_PROFILE:-release}"
case "$profile" in
  release | ci) ;;
  *) echo "staging: OMGUI_RELEASE_PROFILE must be release or ci (got $profile)" >&2; exit 2 ;;
esac

os=$(uname -s)
case "$os" in
  Linux) os=linux ;;
  Darwin) os=darwin ;;
  MINGW* | MSYS* | CYGWIN*) os=windows ;;
  *) echo "staging: unsupported OS $(uname -s)" >&2; exit 2 ;;
esac
arch=$(uname -m)
case "$arch" in
  x86_64 | amd64) arch=x64 ;;
  aarch64 | arm64) arch=arm64 ;;
esac
platform="$os-$arch"
exe=""
[[ $os == windows ]] && exe=".exe"

cargo_target="${CARGO_TARGET_DIR:-$root/target}"
out="$cargo_target/release"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

app=omgui
stub=omgui-sandbox-stub
netd=omgui-netd
names=("$app$exe" "$stub$exe" "$netd$exe")
archive="$out/omgui-$platform.tar.gz"

staging="$(mktemp -d "$out/.omgui-stage.XXXXXXXX")"
verify="$staging/verify"
trap 'rm -rf "$staging"' EXIT
mkdir "$verify"

# ---- build the three production binaries ----
if [[ $profile == release ]]; then
  cargo build --locked --release -p "$app" -p "$stub"
  bin_dir="$cargo_target/release"
else
  cargo build --locked --profile ci -p "$app" -p "$stub"
  bin_dir="$cargo_target/ci"
fi
cp "$bin_dir/$app$exe" "$staging/"
cp "$bin_dir/$stub$exe" "$staging/"
# Production netd: deliberately without the omgui_netd_test tag (the tagged
# test daemon exists only for workspace tests via OMGUI_NETD and never ships).
go build -C netd -tags= -o "$staging/$netd$exe" ./cmd/omgui-netd
if [[ $os != windows ]]; then
  chmod 755 "${names[@]/#/$staging/}"
fi

# ---- assemble the archive in the disposable staging dir, then validate ----
tar -czf "$staging/omgui-$platform.tar.gz" -C "$staging" "${names[@]}"
tar -xzf "$staging/omgui-$platform.tar.gz" -C "$verify"
[[ $(find "$verify" -mindepth 1 -maxdepth 1 | wc -l) -eq ${#names[@]} ]]
for name in "${names[@]}"; do
  [[ -f "$verify/$name" && -s "$verify/$name" ]]
  cmp -s "$staging/$name" "$verify/$name"
  if [[ $os != windows ]]; then
    [[ -x "$verify/$name" ]]
  fi
done

# ---- atomic move into place, with the updater-style sha256 sidecar ----
mv "$staging/omgui-$platform.tar.gz" "$archive"
(cd "$out" && sha256sum "omgui-$platform.tar.gz" > "omgui-$platform.tar.gz.sha256")
echo "staged (profile=$profile): $archive"
echo "payload: ${names[*]}"
