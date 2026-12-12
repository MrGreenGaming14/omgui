#!/usr/bin/env bash
# Stage the portable Electron release without publishing it. The archive
# root is the runtime directory that the installer and updater launch intact.
#
# Usage: bash scripts/stage-release.sh
# Run npm ci --prefix desktop first to install the locked Electron runtime.
# On Windows, also install the x86_64-unknown-linux-musl target via rustup.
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

if [[ $suffix ]]; then
  # The Docker Desktop guest needs a Linux binary, not the native Windows stub.
  # Rust's musl target ships its own static C runtime and rust-lld can link it on Windows.
  target=x86_64-unknown-linux-musl
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
    cargo build --locked --profile "$profile" --target "$target" -p omgui-sandbox-stub
  cp "$CARGO_TARGET_DIR/$target/$profile/omgui-sandbox-stub" "$payload/omgui-sandbox-stub-linux"
  chmod 755 "$payload/omgui-sandbox-stub-linux"
fi

# Build the native addon and the standalone Rust helpers packaged beside Electron.
npm --prefix desktop run build:native -- --profile "$profile" -p omgui-sandbox-stub -p omgui-mcp
npm --prefix desktop run build
helpers=(omgui-sandbox-stub omgui-bridge)
for helper in "${helpers[@]}"; do
  cp "$CARGO_TARGET_DIR/$profile/$helper$suffix" "$payload/"
done
# The tagged netd is only for tests and must never ship.
go build -C netd -tags= -o "$payload/omgui-netd$suffix" ./cmd/omgui-netd

cp -R "$runtime/." "$payload/"
mv "$payload/electron$suffix" "$payload/omgui$suffix"
rm -f "$payload/resources/default_app.asar"
app="$payload/resources/app"
mkdir -p "$app/native"
cp -R desktop/dist "$app/"
cp desktop/native/omgui_app.node "$app/native/"
cp desktop/assets/LICENSE-omp desktop/renderer/LICENSE-{lucide,LobeHub} "$app/"

# The updater authenticates this manifest and matches it to the Rust build version.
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

if [[ ! $suffix ]]; then
  # An unprivileged archive must not install a setuid binary. Chromium's user
  # namespace sandbox works without it where the OS permits user namespaces.
  chmod 755 "$payload"/{omgui,omgui-bridge,omgui-netd,omgui-sandbox-stub,chrome-sandbox,chrome_crashpad_handler}
fi
(cd "$payload" && tar -czf "$staging/$archive" -- *)
tar -xzf "$staging/$archive" -C "$verify"
for file in "omgui$suffix" "omgui-bridge$suffix" "omgui-netd$suffix" "omgui-sandbox-stub$suffix" \
    icudtl.dat resources.pak locales/en-US.pak resources/app/package.json resources/app/native/omgui_app.node \
    resources/app/dist/{main.cjs,preload.cjs,assets/omp.ico,renderer/index.html,renderer/index.js}; do
  [[ -s "$verify/$file" ]]
done
if [[ $suffix ]]; then
  # Check the companion in the archive, not the compiler output: it must be an
  # x86-64 ELF executable with no interpreter from the container's filesystem.
  node -e '
    const file = process.argv[1];
    const elf = require("node:fs").readFileSync(file);
    const bad = () => { throw new Error(`${file}: expected a static x86-64 Linux ELF executable`); };
    if (elf.length < 64 || elf.subarray(0, 7).toString("hex") !== "7f454c46020101" ||
        ![0, 3].includes(elf[7]) || ![2, 3].includes(elf.readUInt16LE(16)) ||
        elf.readUInt16LE(18) !== 62 || elf.readBigUInt64LE(24) === 0n) bad();
    const offset = Number(elf.readBigUInt64LE(32));
    const width = elf.readUInt16LE(54);
    const count = elf.readUInt16LE(56);
    if (offset < 64 || width !== 56 || !count || offset + width * count > elf.length) bad();
    let loadable = false;
    for (let i = 0; i < count; ++i) {
      const type = elf.readUInt32LE(offset + width * i);
      if (type === 3) bad();  // PT_INTERP
      if (type === 1) loadable = true;  // PT_LOAD
    }
    if (!loadable) bad();
  ' "$verify/omgui-sandbox-stub-linux"
else
  for file in omgui omgui-bridge omgui-netd omgui-sandbox-stub chrome-sandbox chrome_crashpad_handler; do
    [[ -x "$verify/$file" && ! -u "$verify/$file" ]]
  done
fi
# Exercise the archive's Electron executable and native addon without a display.
(cd "$verify" && ELECTRON_RUN_AS_NODE=1 "./omgui$suffix" -e 'require("./resources/app/native/omgui_app.node")')
(cd "$staging" && sha256sum "$archive" > "$archive.sha256")
mv "$staging/$archive" "$staging/$archive.sha256" "$out/"
echo "Staged Electron ($profile): $out/$archive"
