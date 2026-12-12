# Install Oh My GUI

[Documentation index](README.md) · [First run](first-run.md) · [Updates and recovery](updates.md)

## Platforms and requirements

Oh My GUI publishes nightly prereleases, not stable installers. Use the archive for your desktop OS and CPU architecture.

| Platform | Published nightly archive | Automated CI | Status |
| --- | --- | --- | --- |
| Linux x64 | Yes | `ubuntu-24.04` | Ubuntu 24.04 is the build and CI baseline. Run the app in a graphical X11 or Wayland session with a working graphics driver; on Ubuntu with Mesa, use `libvulkan1` and `mesa-vulkan-drivers`. Xvfb in CI is not an interactive desktop. |
| Windows x64 | Yes | `windows-latest` | Use a native Windows desktop session with a working graphics driver. The Windows CI GUI tests use a software test backend, not a hardware graphics acceptance test. |
| macOS | No | No | Experimental source use only; [#630](https://github.com/MrGreenGaming14/omp-gui/issues/630) tracks macOS CI. |
| Other architectures and OSes | No | No | Unsupported for this release; a platform name in the local packaging script is not a support guarantee. |

These are the known [CI environments](../.github/workflows/ci.yml), not minimum system requirements. No older distro or Windows version, minimum GPU/driver, or minimum RAM is established by those jobs. A packaged launch does not require Git, Rust, Go, or a source tree. Chat requires a separately installed [harness and model provider](first-run.md).

On Linux, install `zenity` or `kdialog` if you want to use the app's file and folder pickers. You can enter the project folder path directly in [First run](first-run.md#2-open-a-disposable-project) without a picker.

## Download and verify a nightly

Open the [GitHub releases list](https://github.com/MrGreenGaming14/omgui/releases), choose a published nightly, and copy its exact tag. Choose the archive and both sidecars for your platform from the **same tag**; GitHub's automatic **Source code** downloads are not desktop builds. For a historical release signed under the former repository name, use the verification instructions linked from that release.

| Platform | Archive | Checksum | Build attestation |
| --- | --- | --- | --- |
| Linux x64 | `omgui-linux-x64.tar.gz` | `omgui-linux-x64.tar.gz.sha256` | `omgui-linux-x64.tar.gz.sigstore.json` |
| Windows x64 | `omgui-windows-x64.tar.gz` | `omgui-windows-x64.tar.gz.sha256` | `omgui-windows-x64.tar.gz.sigstore.json` |

Install a current [GitHub CLI](https://cli.github.com/) with `gh attestation verify` and sign in with `gh auth login`. Start in a writable parent directory with no existing `omgui-<tag>` subdirectory. Run the whole block for your platform and enter the tag when prompted. Older nightlies can be pruned; if any file is missing, stop and choose a still-published release. Do not extract or run anything if a download, checksum, or attestation check fails. The checksum checks the archive bytes; the attestation checks that those bytes were built by this repository's `nightly.yml` workflow from `refs/heads/main`.

### Linux x64 (Bash)

Use Bash, `curl`, `sha256sum`, and `tar`.

```bash
(
  set -euo pipefail
  repo=MrGreenGaming14/omgui
  read -r -p 'Nightly tag from the releases page: ' tag
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9]+$ ]] || { echo 'Invalid nightly tag' >&2; exit 1; }
  asset=omgui-linux-x64.tar.gz
  mkdir "omgui-$tag"
  cd "omgui-$tag"
  for file in "$asset" "$asset.sha256" "$asset.sigstore.json"; do
    curl --fail --silent --show-error --location \
      "https://github.com/$repo/releases/download/$tag/$file" --output "$file"
  done
  actual=$(sha256sum -- "$asset")
  if [[ "$actual" != "$(<"$asset.sha256")" ]]; then
    echo 'SHA-256 mismatch or unexpected checksum file' >&2
    exit 1
  fi
  gh attestation verify "$asset" --bundle "$asset.sigstore.json" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/nightly.yml" --source-ref refs/heads/main
  mkdir app
  tar -xzf "$asset" -C app
  cd app
  for file in omgui omgui-sandbox-stub omgui-netd; do
    test -f "$file" && test -s "$file" && test -x "$file" || exit 1
  done
  ./omgui
)
```

### Windows x64 (PowerShell)

Use PowerShell, `curl.exe`, and `tar.exe`.

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $repo = 'MrGreenGaming14/omgui'
    $tag = Read-Host 'Nightly tag from the releases page'
    if ($tag -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9]+$') { throw 'Invalid nightly tag' }
    $asset = 'omgui-windows-x64.tar.gz'
    $install = New-Item -ItemType Directory -Path "omgui-$tag"
    Push-Location -LiteralPath $install.FullName
    try {
        foreach ($file in @($asset, "$asset.sha256", "$asset.sigstore.json")) {
            curl.exe --fail --silent --show-error --location `
                "https://github.com/$repo/releases/download/$tag/$file" --output $file
            if ($LASTEXITCODE -ne 0) { throw "Download failed: $file" }
        }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $asset).Hash
        $expectedLine = "$($hash.ToLowerInvariant())  $asset"
        if ((Get-Content -Raw -LiteralPath "$asset.sha256").TrimEnd("`r", "`n") -cne $expectedLine) {
            throw 'SHA-256 mismatch or unexpected checksum file'
        }
        gh attestation verify $asset --bundle "$asset.sigstore.json" --repo $repo `
            --signer-workflow "$repo/.github/workflows/nightly.yml" --source-ref refs/heads/main
        if ($LASTEXITCODE -ne 0) { throw 'Attestation verification failed' }
        New-Item -ItemType Directory -Path app | Out-Null
        tar.exe -xzf $asset -C app
        if ($LASTEXITCODE -ne 0) { throw 'Archive extraction failed' }
        Set-Location -LiteralPath app
        foreach ($file in @('omgui.exe', 'omgui-sandbox-stub.exe', 'omgui-sandbox-stub-linux', 'omgui-netd.exe')) {
            $item = Get-Item -LiteralPath $file
            if ($item.PSIsContainer -or $item.Length -eq 0) { throw "Invalid archive entry: $file" }
        }
        .\omgui.exe
    } finally {
        Pop-Location
    }
}
```

Keep the entire `app` directory intact. Electron releases include `omgui-bridge`, resources, and Electron runtime files alongside the launcher and the original companions. To move or replace the app, move or replace the complete directory. See [Updates and recovery](updates.md) for an existing installation and [Data and configuration](data.md) for what lives outside the app directory.

The Windows archive also includes the Linux guest stub for the optional [Docker Desktop sandbox](user-guide.md#docker-sandboxes-on-windows). Keep it next to `omgui.exe`; it does not replace the native `omgui-sandbox-stub.exe`.

On Windows, the app sets the AppUserModelID `MrGreenGaming14.OMGUI` for every channel and does not change it between versions. A pin created from the running window of this build points at the launcher you started, not at a versioned update folder, and uses the OMP icon. Pins or Start-menu shortcuts created before this version, or created in Explorer, do not pick that up: recreate them by pinning the running window again, or set `System.AppUserModel.ID` on them to that exact value. The `omgui.exe` file icon itself stays Electron's until the release pipeline embeds the OMP icon.

## Build from source

Use this instead of downloading a packaged build. These steps stage the complete Electron archive from the repository's default branch. To build a specific revision, check it out after cloning and before staging. A local archive does not carry the nightly's published attestation or injected version. Install Node.js 24, current stable Rust, and [Go 1.24.0 or later](https://go.dev/doc/install), as required by [`netd/go.mod`](../netd/go.mod).

### Linux x64 source build (Bash)

On Ubuntu 24.04, install build tools and graphics libraries:

```bash
sudo apt-get update && sudo apt-get install -y build-essential cmake pkg-config curl git python3 \
  libxkbcommon-dev libwayland-dev libvulkan1 mesa-vulkan-drivers
```

Install [stable Rust with rustup](https://rustup.rs/) and Go, then run from a graphical desktop. Use your GPU vendor's runtime/driver if you do not use Mesa.

```bash
(
  set -euo pipefail
  . "$HOME/.cargo/env"
  rustc --version
  go version
  git clone https://github.com/MrGreenGaming14/omgui.git
  cd omgui
  npm ci --prefix desktop
  bash scripts/stage-release.sh
  mkdir app
  tar -xzf target/release/omgui-linux-x64.tar.gz -C app
  ./app/omgui
)
```

### Windows x64 source build (Git Bash)

Install [Git for Windows](https://gitforwindows.org/) and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with **Desktop development with C++** and the Windows SDK. Install [Rust with rustup](https://rustup.rs/) and select the stable x64 MSVC toolchain. Run these commands in Git Bash. If the linker is not found, launch Git Bash from Developer PowerShell for VS.

```bash
(
  set -euo pipefail
  git clone https://github.com/MrGreenGaming14/omgui.git
  cd omgui
  rustup target add x86_64-unknown-linux-musl
  npm ci --prefix desktop
  bash scripts/stage-release.sh
  mkdir app
  tar -xzf target/release/omgui-windows-x64.tar.gz -C app
  ./app/omgui.exe
)
```

The extra Rust target builds the Docker guest companion; neither Docker Desktop nor a running daemon is needed to stage the archive.

Next: [open a project and start your first chat](first-run.md). If no window opens, see [Troubleshooting](troubleshooting.md).
