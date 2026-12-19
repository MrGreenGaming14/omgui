#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

profile="${OMGUI_RELEASE_PROFILE:-release}"
case "$profile" in
  release | ci) ;;
  *) echo "staging: OMGUI_RELEASE_PROFILE must be release or ci (got $profile)" >&2; exit 2 ;;
esac

case "$(uname -s):$(uname -m)" in
  Linux:x86_64) platform=linux-x64; suffix="" ;;
  MINGW*:x86_64 | MSYS*:x86_64 | CYGWIN*:x86_64) platform=windows-x64; suffix=.exe ;;
  *) echo "staging: unsupported platform $(uname -sm)" >&2; exit 2 ;;
esac

runtime=$(node -p "require('node:path').join(require('node:path').dirname(require.resolve('electron', { paths: ['./desktop'] })), 'dist')")
if [[ $suffix ]]; then
  runtime=$(cygpath -u "$runtime")
fi
if [[ ! -f "$runtime/electron$suffix" ]]; then
  echo "staging: Electron runtime missing; run npm ci --prefix desktop" >&2
  exit 2
fi

mkdir -p "${CARGO_TARGET_DIR:-target}"
export CARGO_TARGET_DIR
CARGO_TARGET_DIR="$(cd "${CARGO_TARGET_DIR:-target}" && pwd)"
out="$CARGO_TARGET_DIR/release"
mkdir -p "$out"
archive="omgui-$platform.tar.gz"
staging="$(mktemp -d "$out/.omgui-stage.XXXXXXXX")"
trap 'rm -rf "$staging"' EXIT
payload="$staging/app"
verify="$staging/verify"
mkdir "$payload" "$verify"

npm --prefix desktop run build:native -- --profile "$profile" -p omgui-sandbox-stub
npm --prefix desktop run build
helpers=(omgui-sandbox-stub omgui-bridge)
for helper in "${helpers[@]}"; do
  cp "$CARGO_TARGET_DIR/$profile/$helper$suffix" "$payload/"
done
go build -C netd -tags= -o "$payload/omgui-netd$suffix" ./cmd/omgui-netd

rustc --version
go version "$payload/omgui-netd$suffix"
node --version

cp -R "$runtime/." "$payload/"
mv "$payload/electron$suffix" "$payload/omgui$suffix"
rm -f "$payload/resources/default_app.asar"
app="$payload/resources/app"
mkdir -p "$app/native"
cp -R desktop/dist "$app/"
cp desktop/native/omgui_app.node "$app/native/"
cp desktop/assets/LICENSE-omp desktop/ui/LICENSE-lucide desktop/features/session-controls/renderer/LICENSE-LobeHub "$app/"

cargo metadata --locked --no-deps --format-version 1 | node -e '
  const fs = require("node:fs");
  const { version } = JSON.parse(fs.readFileSync(0, "utf8")).packages.find(p => p.name === "omgui-app-node");
  if (process.env.RELEASE_VERSION && process.env.RELEASE_VERSION !== version) {
    throw new Error(`Native version ${version} does not match release ${process.env.RELEASE_VERSION}`);
  }
  fs.writeFileSync(process.argv[1], JSON.stringify({
    name: "omgui", productName: "Oh My GUI", version, main: "dist/main.cjs"
  }, null, 2) + "\n");
' "$app/package.json"

if [[ $suffix ]]; then
  node desktop/build/windows-version.mjs set "$(cygpath -w "$payload/omgui$suffix")" --manifest "$(cygpath -w "$app/package.json")"
else
  chmod 755 "$payload"/{omgui,omgui-bridge,omgui-netd,omgui-sandbox-stub,chrome-sandbox,chrome_crashpad_handler}
fi
payload_exe="$payload/omgui$suffix"
if [[ $suffix ]]; then
  payload_exe="$(cygpath -w "$payload_exe")"
fi
node desktop/build/production-fuses.mjs stamp "$payload_exe"
(cd "$payload" && tar -czf "$staging/$archive" -- *)
tar -xzf "$staging/$archive" -C "$verify"
for file in "omgui$suffix" "omgui-bridge$suffix" "omgui-netd$suffix" "omgui-sandbox-stub$suffix" \
    icudtl.dat resources.pak locales/en-US.pak resources/app/package.json resources/app/native/omgui_app.node \
    resources/app/dist/{main.cjs,preload.cjs,assets/omp.ico,renderer/index.html,renderer/index.js} \
    resources/app/dist/web/{index.html,index.js,index.css,manifest.webmanifest,icon-192.png,icon-512.png}; do
  [[ -s "$verify/$file" ]]
done
if [[ ! $suffix ]]; then
  for file in omgui omgui-bridge omgui-netd omgui-sandbox-stub chrome-sandbox chrome_crashpad_handler; do
    [[ -x "$verify/$file" && ! -u "$verify/$file" ]]
  done
fi
staged_exe="$verify/omgui$suffix"
if [[ $suffix ]]; then
  staged_exe="$(cygpath -w "$staged_exe")"
fi
node desktop/build/production-fuses.mjs verify "$staged_exe"
if [[ $suffix ]]; then
  node desktop/build/windows-version.mjs verify "$staged_exe" --manifest "$(cygpath -w "$verify/resources/app/package.json")"
fi
if [[ "$(uname -s)" == Linux* && -z "${DISPLAY:-}" ]]; then
  xvfb-run -a node desktop/build/packaged-security.mjs "$staged_exe"
else
  node desktop/build/packaged-security.mjs "$staged_exe"
fi
(cd "$staging" && sha256sum "$archive" > "$archive.sha256")
mv "$staging/$archive" "$staging/$archive.sha256" "$out/"
echo "Staged Electron ($profile): $out/$archive"
