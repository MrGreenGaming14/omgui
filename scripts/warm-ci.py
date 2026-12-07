#!/usr/bin/env python3
"""Warm Cargo target for pull-request CI: trusted seed producer and verified restore.

.github/workflows/warm-seed.yml compiles every push to main (`stamp`, `build`, `pack`)
and uploads the compiled `target/ci` units plus the locked Cargo registry as run
artifacts. Pull requests (.github/workflows/ci-warm.yml, via .github/actions/warm-target)
`restore` that seed, so cargo recompiles only what the pull request changed.

Freshness is cargo's own. Cargo treats a path crate as fresh when no source file in its
dep-info is newer than the fingerprint; everything else (rustc -vV, profile, features,
flags, dependency graph, Cargo.lock, env!) is hashed into the fingerprint. So the two
sides agree on a content-addressed date:

* seed (`stamp`, before the build): every workspace file outside .git and target/ gets
  mtime T0 and its SHA-256 (and, on POSIX, executable bit) goes into the manifest.
* consumer (`restore`): a file whose path, content and mode equal the manifest gets T0,
  every other file (changed, new, renamed) is dated after every restored output, and
  deleted files are missing, so cargo rebuilds every unit that reads them.

Restored uplifted outputs (files directly in target/ci/) are deleted, so every binary
there was linked or validated by cargo in the consuming job.

A seed is used only if every check passes; anything else is a miss that leaves nothing
behind, and the job builds with the production read-only caches instead:
* the run: this repository (no fork), warm-seed.yml, push/dispatch on main, successful;
  its commit is on main and an ancestor of the pull request base;
* every artifact: from that run, unexpired, its zip SHA-256 equal to the API digest,
  every part's stream SHA-256, file count and entry types equal to the manifest;
* the job: this script's own SHA-256, OS, toolchain, workspace and CARGO_HOME paths,
  compile-affecting environment and runner image equal to the seed's; enough disk.

On Windows the seed also ships the registry as an NTFS VHDX, mounted at
$CARGO_HOME/registry while the target parts unpack (48k small files take ~90 s through
tar, the image ~35 s). The image is a private local copy: nothing is written back. Any
doubt about the volume falls back to the registry tar part of the same seed.

Subcommands: stamp, build, pack (seed side); restore (consumer).
Tests: scripts/warm-ci-test.py (no cargo, no mounts).
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from collections.abc import Mapping
from pathlib import Path

T0 = 946684800  # 2000-01-01T00:00:00Z: older than any build output.
PROFILE = "ci"
SEED_WORKFLOW = ".github/workflows/warm-seed.yml"
SEED_BRANCH = "main"
SEED_EVENTS = {"push", "workflow_dispatch"}
MANIFEST = "warm-seed.json"
TARGET_PARTS = 4
ZSTD_LEVEL = 3
SKIP_DIRS = {".git", "target"}
# What a profile directory keeps; uplifted and auxiliary outputs are recreated by cargo.
PROFILE_KEEP = {".fingerprint", "build", "deps"}
TARGET_KEEP = {"CACHEDIR.TAG"}
CARGO_HOME_PARTS = ("registry/index", "registry/cache", "registry/src", "git/db", "git/checkouts")
REG_DIRS = ("cache", "index", "src")
# Environment that changes compiled output or where it lives: equal on both sides.
GATED_ENV = (
    "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_BUILD_RUSTFLAGS",
    "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR",
    "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
    "CARGO_PROFILE_CI_INCREMENTAL", "CARGO_INCREMENTAL",
    # Wrappers and tool overrides are deliberately not in cargo's fingerprints.
    "RUSTC", "RUSTDOC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTDOC",
)
IMAGE_ENV = ("ImageOS", "ImageVersion", "RUNNER_ARCH")
HEADROOM = 4 << 30  # free disk left for the pull request's own compile
WINDOWS = os.name == "nt"

# The warm lanes' commands (ci-warm.yml), profile ci, --locked. One target dir, so
# shared units are built once.
COMPILE_SET = [
    # rust lanes: `--workspace --lib --bins --test '*'`, ci-platform's lib + rest archives.
    (None, ["test", "--workspace", "--lib", "--bins", "--test", "*", "--no-run"]),
    (None, ["build", "-p", "omgui-sandbox-stub"]),
    # package: scripts/stage-release.sh with OMGUI_RELEASE_PROFILE=ci.
    (None, ["build", "-p", "omgui", "-p", "omgui-sandbox-stub"]),
    # Doctests only build by running.
    ("linux", ["test", "--workspace", "--doc"]),
    ("linux", ["test", "-p", "omgui-surfaces", "-p", "omgui-ui-surfaces", "-p", "omgui",
               "--features", "omgui/remote-video", "--no-run"]),
]


class Miss(Exception):
    """The seed cannot be used; the job builds with the production caches instead."""


def log(msg: str) -> None:
    print(msg, flush=True)


def run_text(cmd: list[str]) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, encoding="utf-8").stdout


def toolchain() -> dict[str, str]:
    return {"rustc": run_text(["rustc", "-vV"]).strip(), "cargo": run_text(["cargo", "-V"]).strip()}


def cargo_home() -> Path:
    home = os.environ.get("CARGO_HOME")
    return Path(home) if home else Path.home() / ".cargo"


def norm(p: str | Path) -> str:
    return os.path.normcase(os.path.abspath(str(p)))


def runner_os() -> str:
    return "windows" if WINDOWS else "linux"


def file_hash(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while block := f.read(1 << 20):
            h.update(block)
    return h.hexdigest()


def tool_digest() -> str:
    """Producer and consumer must run the same script (a format change is a miss)."""
    return file_hash(Path(__file__).resolve())


def executable(path: Path) -> bool:
    return not WINDOWS and bool(path.stat().st_mode & stat.S_IXUSR)


def set_mtime(path: Path, when: float) -> None:
    os.utime(path, (when, when))


def gib(n: float) -> str:
    return f"{n / 2**30:.2f} GiB"


def write_outputs(**values: str) -> None:
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as f:
            f.write("".join(f"{k}={v}\n" for k, v in values.items()))


def walk(root: Path):
    """(relative posix path, Path) of every regular file outside .git, target/ and .warm-*."""
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir == ".":
            dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
            rel_dir = ""
        dirnames[:] = [d for d in dirnames if not d.startswith(".warm-")]
        for name in filenames:
            path = Path(dirpath, name)
            if path.is_symlink() or not path.is_file():
                continue
            yield (f"{rel_dir}/{name}" if rel_dir else name).replace(os.sep, "/"), path


def tree_files(top: Path) -> list[Path]:
    out: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(top):
        dirnames.sort()
        out.extend(Path(dirpath, n) for n in sorted(filenames) if not n.startswith(".package-cache"))
    return out


# ---------------------------------------------------------------- seed


def cmd_stamp(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    if (root / "target").exists():
        sys.exit("::error::stamp: target/ must not exist before the seed build")
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        sys.exit("::error::stamp: seeds are built without RUSTC_WRAPPER")
    files, modes = {}, []
    for rel, path in walk(root):
        files[rel] = file_hash(path)
        if executable(path):
            modes.append(rel)
        set_mtime(path, T0)
    manifest = {
        "tool": tool_digest(),
        "t0": T0,
        "os": runner_os(),
        "sha": os.environ.get("GITHUB_SHA") or run_text(["git", "-C", str(root), "rev-parse", "HEAD"]).strip(),
        "run": os.environ.get("GITHUB_RUN_ID", ""),
        "toolchain": toolchain(),
        "workspace": str(root),
        "cargo_home": str(cargo_home().resolve()),
        "env": {k: os.environ.get(k, "") for k in GATED_ENV},
        "image": {k: os.environ.get(k, "") for k in IMAGE_ENV},
        "files": files,
        "modes": sorted(modes),
    }
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / MANIFEST).write_text(json.dumps(manifest, indent=1, sort_keys=True), encoding="utf-8")
    log(f"stamp: {len(files)} files dated {T0}, {len(modes)} executable")
    return 0


def cmd_build(args: argparse.Namespace) -> int:
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        sys.exit("::error::build: seeds are built without RUSTC_WRAPPER")
    for only, cmd in [(None, ["fetch"])] + COMPILE_SET:
        if only in (None, runner_os()):
            full = ["cargo", *cmd, "--locked"] + ([] if cmd == ["fetch"] else ["--profile", PROFILE])
            log(f"::group::{' '.join(full)}")
            start = time.monotonic()
            subprocess.run(full, check=True)
            log(f"::endgroup::\n{' '.join(full)}: {time.monotonic() - start:.0f}s")
    return 0


def verify_clean(root: Path, manifest: dict) -> None:
    """A seed is valid only if the build left the stamped sources and toolchain alone."""
    now = {}
    for rel, path in walk(root):
        now[rel] = file_hash(path)
        if rel in manifest["files"] and path.stat().st_mtime != T0:
            sys.exit(f"::error::{rel} was re-dated during the build")
    if now != manifest["files"]:
        changed = sorted(k for k in set(now) | set(manifest["files"]) if now.get(k) != manifest["files"].get(k))
        sys.exit(f"::error::the build changed workspace files: {changed[:20]}")
    if toolchain() != manifest["toolchain"]:
        sys.exit("::error::the toolchain changed during the build")


def partition(files: list[Path], count: int) -> list[list[tuple[Path, int]]]:
    """`count` contiguous slices of roughly equal raw size, none empty."""
    sized = [(f, f.lstat().st_size) for f in files]
    goal = sum(n for _, n in sized) / count
    parts: list[list[tuple[Path, int]]] = [[] for _ in range(count)]
    i, size = 0, 0
    for f, n in sized:
        if parts[i] and size + n / 2 > goal and i < count - 1:
            i, size = i + 1, 0
        parts[i].append((f, n))
        size += n
    if any(not p for p in parts):
        sys.exit(f"::error::cannot split {len(sized)} files into {count} parts")
    return parts


def write_part(name: str, kind: str, dest: Path, files: list[tuple[Path, int]], base: Path, threads: int) -> dict:
    """One self-contained PAX tar of regular files ('/' names relative to base) through zstd."""
    proc = subprocess.Popen(["zstd", "-q", "-f", f"-{ZSTD_LEVEL}", f"-T{threads}", "-o", str(dest)],
                            stdin=subprocess.PIPE)
    try:
        with tarfile.open(fileobj=proc.stdin, mode="w|", format=tarfile.PAX_FORMAT) as tar:
            for f, n in files:
                info = tar.gettarinfo(str(f), arcname=f.relative_to(base).as_posix())
                if info.islnk():  # each part extracts alone, and restore rejects links
                    info.type, info.linkname, info.size = tarfile.REGTYPE, "", n
                if not info.isreg():
                    sys.exit(f"::error::{f} is not a regular file")
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                with open(f, "rb") as fh:
                    tar.addfile(info, fh)
    finally:
        proc.stdin.close()
    if proc.wait():
        sys.exit(f"::error::zstd failed for {dest}")
    return {"name": name, "kind": kind, "file": dest.name, "bytes": dest.stat().st_size,
            "raw_bytes": sum(n for _, n in files), "files": len(files), "sha256": file_hash(dest)}


def cmd_pack(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    out = Path(args.out).resolve()
    manifest = json.loads((out / MANIFEST).read_text(encoding="utf-8"))
    verify_clean(root, manifest)
    base = root / "target" / PROFILE
    keep = [base / k for k in sorted(PROFILE_KEEP) if (base / k).is_dir()]
    if not keep:
        sys.exit(f"::error::{base} has none of {sorted(PROFILE_KEEP)}")
    home = cargo_home().resolve()
    hfiles = [f for p in CARGO_HOME_PARTS for f in tree_files(home / p)]
    if not hfiles:
        sys.exit(f"::error::no registry under {home}")
    jobs = [(f"target-{i:02d}", "target", files, root)
            for i, files in enumerate(partition([f for d in keep for f in tree_files(d)], TARGET_PARTS))]
    jobs.append(("cargo-home", "cargo-home", [(f, f.lstat().st_size) for f in hfiles], home))
    workers = min(len(jobs), max(1, (os.cpu_count() or 2) // 2))
    threads = max(1, (os.cpu_count() or 2) // workers)
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        parts = list(pool.map(lambda j: write_part(j[0], j[1], out / f"{j[0]}.tar.zst", j[2], j[3], threads), jobs))
    if WINDOWS:
        if any((home / p).exists() for p in CARGO_HOME_PARTS if p.startswith("git/")):
            log("::notice::git dependencies are not in the registry volume; consumers restore the tar part")
        else:
            parts.append(pack_volume(home / "registry", out))
    manifest["parts"] = parts
    (out / MANIFEST).write_text(json.dumps(manifest, indent=1, sort_keys=True), encoding="utf-8")
    for p in parts:
        log(f"pack: {p['file']} {p['files']} files {gib(p['raw_bytes'])} raw -> {gib(p['bytes'])}")
    return 0


# ---------------------------------------------------------------- registry volume (Windows)


VOLUME_SYSTEM = frozenset({"System Volume Information", "$RECYCLE.BIN"})
REPARSE = 0x400  # FILE_ATTRIBUTE_REPARSE_POINT: symlinks, junctions, mount points
LABEL = "cargoreg"

ATTACH_PS = r"""
$ErrorActionPreference = 'Stop'
$null = Mount-DiskImage -ImagePath $env:RV_IMAGE -StorageType VHDX -Access ReadWrite -NoDriveLetter
$disk = Get-DiskImage -ImagePath $env:RV_IMAGE | Get-Disk
if ($disk.IsOffline) { Set-Disk -Number $disk.Number -IsOffline $false }
if ($disk.IsReadOnly) { Set-Disk -Number $disk.Number -IsReadOnly $false }
if ($env:RV_FORMAT -eq '1') {
  Initialize-Disk -Number $disk.Number -PartitionStyle MBR
  $p = New-Partition -DiskNumber $disk.Number -UseMaximumSize
  $null = Format-Volume -Partition $p -FileSystem NTFS -NewFileSystemLabel $env:RV_LABEL -Confirm:$false -Force
}
$parts = @(Get-Partition -DiskNumber $disk.Number)
if ($parts.Count -ne 1) { throw "expected one partition, found $($parts.Count)" }
$p = $parts[0]
foreach ($ap in @($p.AccessPaths)) {
  if ($ap -match '^[A-Za-z]:\\$') { Remove-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $p.PartitionNumber -AccessPath $ap }
}
Add-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $p.PartitionNumber -AccessPath $env:RV_MOUNT
$p = Get-Partition -DiskNumber $disk.Number -PartitionNumber $p.PartitionNumber
$v = Get-Volume -Partition $p
$disk = Get-Disk -Number $disk.Number
[pscustomobject]@{ access_paths = @($p.AccessPaths); filesystem = [string]$v.FileSystem;
  label = [string]$v.FileSystemLabel; read_only = [bool]$disk.IsReadOnly } | ConvertTo-Json -Compress
"""

DETACH_PS = r"""
$ErrorActionPreference = 'Stop'
$img = Get-DiskImage -ImagePath $env:RV_IMAGE
if (-not $img.Attached) { return }
$disk = $img | Get-Disk
foreach ($p in @(Get-Partition -DiskNumber $disk.Number)) {
  if (@($p.AccessPaths) -contains $env:RV_MOUNT) {
    Remove-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $p.PartitionNumber -AccessPath $env:RV_MOUNT
  }
}
Dismount-DiskImage -ImagePath $env:RV_IMAGE | Out-Null
"""


def powershell(script: str, **env: str) -> str:
    e = dict(os.environ, **{f"RV_{k.upper()}": v for k, v in env.items()})
    p = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                        "-Command", script], env=e, capture_output=True, encoding="utf-8", errors="replace")
    if p.returncode:
        raise Miss(f"powershell exit {p.returncode}: {' '.join((p.stderr or p.stdout).split())[-1500:]}")
    return p.stdout


def mount_arg(path: Path) -> str:
    return str(path).rstrip("\\") + "\\"  # Add-PartitionAccessPath wants a trailing separator


def attach(image: Path, mnt: Path, fresh: bool) -> None:
    info = json.loads(powershell(ATTACH_PS, image=str(image), mount=mount_arg(mnt), label=LABEL,
                                 format="1" if fresh else "0"))
    paths = info.get("access_paths") or []
    paths = [paths] if isinstance(paths, str) else paths
    if (not any(norm(a) == norm(mount_arg(mnt)) for a in paths) or any(len(a) == 3 and a[1:] == ":\\" for a in paths)
            or (info.get("filesystem"), info.get("label"), info.get("read_only")) != ("NTFS", LABEL, False)):
        raise Miss(f"attach: unexpected volume {info}")


def detach(image: Path, mnt: Path) -> None:
    powershell(DETACH_PS, image=str(image), mount=mount_arg(mnt))


def scan(top: Path, volume: bool = False) -> list[tuple[str, int, int]]:
    """Sorted (path, size, mtime_ns) below a registry root holding only index/cache/src,
    plain directories and regular files (no links, reparse points or special files)."""
    stack: list[os.DirEntry] = []
    with os.scandir(top) as it:
        for e in it:
            if volume and e.name in VOLUME_SYSTEM and e.is_dir(follow_symlinks=False):
                continue
            if e.name in REG_DIRS and e.is_dir(follow_symlinks=False):
                stack.append(e)
            elif volume:
                raise Miss(f"unexpected {e.name!r} at the registry root {top}")
    out = []
    while stack:
        e = stack.pop()
        st = e.stat(follow_symlinks=False)
        rel = os.path.relpath(e.path, top).replace(os.sep, "/")
        if e.is_symlink() or getattr(st, "st_file_attributes", 0) & REPARSE:
            raise Miss(f"link or reparse point {rel} in the registry")
        if stat.S_ISDIR(st.st_mode):
            with os.scandir(e.path) as it:
                stack.extend(it)
        elif stat.S_ISREG(st.st_mode):
            if not e.name.startswith(".package-cache"):
                out.append((rel, st.st_size, st.st_mtime_ns))
        else:
            raise Miss(f"special file {rel} in the registry")
    return sorted(out)


def tree_digest(top: Path, entries: list[tuple[str, int, int]]) -> str:
    """Path, size, mtime and content of every file: what cargo can observe."""
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        hashes = list(pool.map(lambda e: file_hash(top / e[0]), entries))
    h = hashlib.sha256()
    for (rel, size, mtime), fh in zip(entries, hashes):
        h.update(f"{rel}\t{size}\t{mtime}\t{fh}\n".encode())
    return h.hexdigest()


def pack_volume(reg: Path, out: Path) -> dict:
    """Copy the registry into a fresh dynamic NTFS VHDX, prove the copy equal, ship it zstd."""
    entries = scan(reg)
    digest = tree_digest(reg, entries)
    raw = sum(e[1] for e in entries)
    work = Path(tempfile.mkdtemp(prefix="warm-volume-", dir=os.environ.get("RUNNER_TEMP")))
    image, mnt = work / "registry.vhdx", work / "mnt"
    mnt.mkdir()
    # Dynamic: only written blocks take space. Room for slack, MFT and consumer writes.
    max_mb = -(-(raw * 5 // 4 + len(entries) * 8192 + (2 << 30)) // (1 << 20))
    script = work / "create.diskpart"
    script.write_text(f'create vdisk file="{image}" maximum={max_mb} type=expandable\n', encoding="utf-8")
    p = subprocess.run(["diskpart", "/s", str(script)], capture_output=True, encoding="utf-8", errors="replace")
    if p.returncode or not image.is_file():
        sys.exit(f"::error::diskpart exit {p.returncode}: {' '.join(p.stdout.split())[-1500:]}")
    attach(image, mnt, fresh=True)
    try:
        for d in REG_DIRS:
            if (reg / d).is_dir():
                # Data, attributes and 100 ns times; 0-7 are success codes.
                p = subprocess.run(["robocopy", str(reg / d), str(mnt / d), "/E", "/COPY:DAT", "/DCOPY:DAT", "/XJ",
                                    "/XF", ".package-cache*", "/R:0", "/W:0", "/MT:16", "/NFL", "/NDL", "/NP", "/NJH"],
                                   capture_output=True, encoding="utf-8", errors="replace")
                if p.returncode >= 8:
                    sys.exit(f"::error::robocopy {d} exit {p.returncode}: {' '.join(p.stdout.split())[-1500:]}")
        copied = scan(mnt, volume=True)
        if copied != entries or tree_digest(mnt, copied) != digest:
            sys.exit(f"::error::the registry volume differs from {reg}: {sorted(set(entries) ^ set(copied))[:5]}")
    finally:
        detach(image, mnt)
    dest = out / "registry-volume.vhdx.zst"
    if subprocess.run(["zstd", "-q", "-f", f"-{ZSTD_LEVEL}", "-T0", "-o", str(dest), str(image)]).returncode:
        sys.exit("::error::zstd failed for the registry volume")
    part = {"name": "registry-volume", "kind": "volume", "file": dest.name, "bytes": dest.stat().st_size,
            "sha256": file_hash(dest), "files": len(entries), "raw_bytes": raw, "tree_sha256": digest,
            "image_bytes": image.stat().st_size, "image_sha256": file_hash(image)}
    shutil.rmtree(work, ignore_errors=True)
    return part


def prepare_mount_point(reg: Path) -> Path | None:
    """An empty directory at reg; a non-empty one is moved aside (never deleted)."""
    if os.path.lexists(reg):
        st = os.lstat(reg)
        if stat.S_ISLNK(st.st_mode) or getattr(st, "st_file_attributes", 0) & REPARSE or not reg.is_dir():
            raise Miss(f"{reg} is already a link, mount point or file")
        if any(reg.iterdir()):
            aside = reg.with_name(f"{reg.name}.warm-aside")
            if os.path.lexists(aside):
                raise Miss(f"{aside} exists")
            os.replace(reg, aside)
            reg.mkdir()
            return aside
        return None
    reg.mkdir(parents=True)
    return None


def undo_mount_point(reg: Path, aside: Path | None) -> None:
    reg.rmdir()  # only an empty directory or a detached mount point
    if aside:
        os.replace(aside, reg)


def check_mounted(reg: Path) -> None:
    top = sorted(n for n in os.listdir(reg) if n not in VOLUME_SYSTEM)
    if set(top) - set(REG_DIRS) or not {"cache", "index"} <= set(top):
        raise Miss(f"mounted registry holds {top}")
    # std::fs::canonicalize resolves like realpath: a folder-mounted volume without a drive
    # letter must still resolve to the path the seed was built with.
    for d in top:
        real = os.path.realpath(reg / d, strict=True)
        if norm(real) != norm(reg / d):
            raise Miss(f"realpath({reg / d}) = {real}")


# ---------------------------------------------------------------- GitHub API


class Api:
    def __init__(self, repo: str, token: str, server: str):
        self.repo, self.token, self.server = repo, token, server.rstrip("/")

    def request(self, url: str) -> urllib.request.Request:
        req = urllib.request.Request(url)
        req.add_header("Accept", "application/vnd.github+json")
        req.add_header("X-GitHub-Api-Version", "2022-11-28")
        # Artifact downloads redirect to blob storage, which must not see the token.
        req.add_unredirected_header("Authorization", f"Bearer {self.token}")
        return req

    def get(self, path: str) -> dict:
        try:
            with urllib.request.urlopen(self.request(f"{self.server}/repos/{self.repo}/{path}"), timeout=60) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            raise Miss(f"GET {path}: HTTP {e.code}") from e

    def open(self, url: str):
        return urllib.request.urlopen(self.request(url), timeout=120)


def check_run(run: dict, repo: str) -> None:
    repo_info, head = run.get("repository") or {}, run.get("head_repository") or {}
    checks = {
        "repository": repo_info.get("full_name") == repo,
        "no fork": head.get("full_name") == repo and head.get("id") == repo_info.get("id"),
        f"workflow {SEED_WORKFLOW}": (run.get("path") or "").split("@")[0] == SEED_WORKFLOW,
        f"event in {sorted(SEED_EVENTS)}": run.get("event") in SEED_EVENTS,
        f"branch {SEED_BRANCH}": run.get("head_branch") == SEED_BRANCH,
        "completed successfully": (run.get("status"), run.get("conclusion")) == ("completed", "success"),
    }
    failed = [k for k, ok in checks.items() if not ok]
    if failed:
        raise Miss(f"untrusted seed run {run.get('id')}: {', '.join(failed)}")


def check_ancestor(api: Api, sha: str, head: str, what: str) -> None:
    """sha must be head or one of its ancestors."""
    status = api.get(f"compare/{sha}...{head}").get("status")
    if status not in ("ahead", "identical"):
        raise Miss(f"seed {sha} is not an ancestor of {what} {head} ({status})")


def check_manifest(m: dict, run: dict, workspace: Path, tc: dict, env: Mapping[str, str]) -> None:
    problems = []
    expect = {
        "tool": tool_digest(),
        "t0": T0,
        "os": runner_os(),
        "sha": run.get("head_sha"),
        "run": str(run.get("id")),
        "toolchain": tc,
    }
    problems += [f"{k} {m.get(k)!r} != {v!r}" for k, v in expect.items() if m.get(k) != v]
    for key, path in (("workspace", workspace), ("cargo_home", cargo_home().resolve())):
        if norm(m.get(key) or "") != norm(path):
            problems.append(f"{key} {m.get(key)} != {path}")
    for group, keys in (("env", GATED_ENV), ("image", IMAGE_ENV)):
        for k in keys:
            # os.environ is case-insensitive on Windows; a dict copy would not be.
            if (m.get(group) or {}).get(k, "") != env.get(k, ""):
                problems.append(f"{k} {(m.get(group) or {}).get(k)!r} != {env.get(k, '')!r}")
    parts = m.get("parts") or []
    kinds = [p.get("kind") for p in parts]
    ext = {"target": "tar", "cargo-home": "tar", "volume": "vhdx"}
    if (kinds.count("cargo-home") != 1 or "target" not in kinds or kinds.count("volume") > 1
            or len({p.get("name") for p in parts}) != len(parts)
            or any(p.get("file") != f"{p.get('name')}.{ext.get(p.get('kind'))}.zst" for p in parts)):
        problems.append(f"parts {[(p.get('name'), p.get('kind'), p.get('file')) for p in parts]}")
    if problems:
        raise Miss("seed does not match this job: " + "; ".join(problems))


def event_base() -> tuple[str, str]:
    path = os.environ.get("GITHUB_EVENT_PATH")
    if os.environ.get("GITHUB_EVENT_NAME", "").startswith("pull_request") and path:
        return json.loads(Path(path).read_text(encoding="utf-8"))["pull_request"]["base"]["sha"], "pull request base"
    return os.environ.get("GITHUB_SHA", ""), "commit"


# ---------------------------------------------------------------- restore


def tar_binary() -> str:
    if WINDOWS:  # System32\tar.exe is bsdtar; Git's GNU tar is what actions/cache uses
        git_tar = Path(os.environ.get("ProgramFiles", r"C:\Program Files"), "Git", "usr", "bin", "tar.exe")
        if git_tar.exists():
            return str(git_tar)
    return shutil.which("tar") or "tar"


def download(api: Api, art: dict, dest: Path) -> None:
    h = hashlib.sha256()
    with api.open(art["archive_download_url"]) as r, open(dest, "wb") as f:
        while block := r.read(8 << 20):
            h.update(block)
            f.write(block)
    if f"sha256:{h.hexdigest()}" != art["digest"]:
        raise Miss(f"artifact {art['name']} digest sha256:{h.hexdigest()} != {art['digest']}")


def open_member(zpath: Path, member: str) -> tuple[zipfile.ZipFile, object]:
    zf = zipfile.ZipFile(zpath)
    if zf.namelist() != [member]:
        zf.close()
        raise Miss(f"{zpath.name} holds {zf.namelist()}, expected [{member}]")
    return zf, zf.open(member)


def pipe(src, cmd: list[str], cwd: Path | None, stdout, expect_sha256: str, name: str) -> None:
    """Feed src through cmd, checking src's SHA-256; a mismatch found at the end is a miss."""
    proc = subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.PIPE, stdout=stdout)
    h, copied = hashlib.sha256(), True
    try:
        while block := src.read(8 << 20):
            h.update(block)
            proc.stdin.write(block)
    except BrokenPipeError:
        copied = False
    finally:
        try:
            proc.stdin.close()
        except BrokenPipeError:
            copied = False
    if proc.wait() or not copied:
        raise Miss(f"{cmd[0]} failed for {name} ({proc.returncode})")
    if h.hexdigest() != expect_sha256:
        raise Miss(f"{name} sha256 {h.hexdigest()} != manifest {expect_sha256}")


def extract(src, dest: Path, expect_sha256: str, name: str) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    z = subprocess.Popen(["zstd", "-q", "-d", "-c"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        tar = subprocess.Popen([tar_binary(), "-xf", "-"], cwd=dest, stdin=z.stdout)
        z.stdout.close()
        h, copied = hashlib.sha256(), True
        try:
            while block := src.read(8 << 20):
                h.update(block)
                z.stdin.write(block)
        except BrokenPipeError:
            copied = False
        finally:
            try:
                z.stdin.close()
            except BrokenPipeError:
                copied = False
        zs, ts = z.wait(), tar.wait()
    finally:
        if z.poll() is None:
            z.kill()
    if zs or ts or not copied:
        raise Miss(f"extracting {name} failed (zstd {zs}, tar {ts})")
    if h.hexdigest() != expect_sha256:
        raise Miss(f"{name} sha256 {h.hexdigest()} != manifest {expect_sha256}")


def check_staged(top: Path, allowed: tuple[str, ...]) -> tuple[int, float]:
    """Only regular files and directories below allowed prefixes; (file count, newest mtime)."""
    count, newest = 0, 0.0
    for dirpath, dirnames, filenames in os.walk(top):
        for name in dirnames + filenames:
            path = Path(dirpath, name)
            rel = path.relative_to(top).as_posix()
            st = path.lstat()
            if stat.S_ISDIR(st.st_mode):
                if not any(rel == a or rel.startswith(a + "/") or a.startswith(rel + "/") for a in allowed):
                    raise Miss(f"unexpected directory {rel} in the seed")
                continue
            if not stat.S_ISREG(st.st_mode):
                raise Miss(f"non-regular entry {rel} in the seed")
            if not any(rel.startswith(a + "/") for a in allowed):
                raise Miss(f"unexpected file {rel} in the seed")
            count += 1
            newest = max(newest, st.st_mtime)
    return count, newest


def rm(path: Path) -> None:
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


def prune_target(target: Path) -> int:
    """Keep only cargo's build directories; return the number of entries removed."""
    removed = 0
    for entry in list(target.iterdir()):
        if entry.name in TARGET_KEEP:
            continue
        if entry.is_dir() and any((entry / k).is_dir() for k in PROFILE_KEEP):
            for sub in list(entry.iterdir()):
                if sub.name not in PROFILE_KEEP:
                    rm(sub)
                    removed += 1
        else:
            rm(entry)
            removed += 1
    return removed


def restamp(root: Path, files: dict[str, str], modes: list[str], new: float) -> tuple[int, list[str], list[str]]:
    """Date unchanged files T0, everything else `new`; return (unchanged, changed/new, removed).

    A directory gets T0 only when nothing below it changed, appeared or disappeared, so a
    `rerun-if-changed=<dir>` scan still sees a deletion. A build script without
    rerun-if-changed reruns when its package's newest file changes; a deletion alone does
    not change that, so the nearest Cargo.toml above every removed path is dated `new`.
    """
    same, others, present, execs = 0, [], set(), set(modes)
    for rel, path in walk(root):
        present.add(rel)
        if files.get(rel) == file_hash(path) and (WINDOWS or (rel in execs) == executable(path)):
            set_mtime(path, T0)
            same += 1
        else:
            set_mtime(path, new)
            others.append(rel)
    removed = sorted(set(files) - present)
    for rel in removed:
        parts = rel.split("/")[:-1]
        for i in range(len(parts), -1, -1):
            manifest = "/".join(parts[:i] + ["Cargo.toml"])
            if manifest in present:
                set_mtime(root / manifest, new)
                break
    dirty = {""} if others or removed else set()
    for rel in others + removed:
        parts = rel.split("/")[:-1]
        dirty.update("/".join(parts[:i]) for i in range(1, len(parts) + 1))
    for dirpath, dirnames, _ in os.walk(root):
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir == ".":
            dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
            rel_dir = ""
        dirnames[:] = [d for d in dirnames if not d.startswith(".warm-")]
        set_mtime(Path(dirpath), new if rel_dir.replace(os.sep, "/") in dirty else T0)
    return same, others, removed


class Volume:
    """The registry VHDX of the seed, mounted at $CARGO_HOME/registry."""

    def __init__(self, work: Path, reg: Path):
        self.image, self.reg = work / "registry.vhdx", reg
        self.aside: Path | None = None
        self.prepared = self.attached = False

    def mount(self, api: Api, art: dict, part: dict, work: Path) -> None:
        zpath = work / f"{part['name']}.zip"
        download(api, art, zpath)
        zf, src = open_member(zpath, part["file"])
        with zf, src, open(self.image, "wb") as out:
            pipe(src, ["zstd", "-q", "-d", "-c"], None, out, part["sha256"], part["file"])
        zpath.unlink()
        if (self.image.stat().st_size, file_hash(self.image)) != (part["image_bytes"], part["image_sha256"]):
            raise Miss("registry volume image differs from the manifest")
        self.aside = prepare_mount_point(self.reg)
        self.prepared = self.attached = True
        attach(self.image, self.reg, fresh=False)
        check_mounted(self.reg)

    def undo(self) -> None:
        """Back to the runner's own registry; failing that, the job must not run cargo."""
        try:
            if self.attached:
                detach(self.image, self.reg)
            if self.prepared:
                undo_mount_point(self.reg, self.aside)
        except Exception as e:  # noqa: BLE001 - state unknown: fail the job
            sys.exit(f"::error::cannot detach the registry volume: {e}")
        self.prepared = self.attached = False


def restore(args: argparse.Namespace, work: Path, state: dict) -> dict[str, str]:
    root = Path(args.root).resolve()
    if not args.seed_run.isdigit():
        raise Miss(f"no seed run ({args.seed_run!r})")
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        raise Miss("RUSTC_WRAPPER is set; the seed is built without it")
    for tool in ("zstd", tar_binary()):
        if not shutil.which(tool):
            raise Miss(f"{tool} not found")
    if (root / "target").exists():
        raise Miss("target/ already exists")
    api = Api(args.repo, args.token, args.api_url)
    run = api.get(f"actions/runs/{args.seed_run}")
    check_run(run, args.repo)
    check_ancestor(api, run["head_sha"], SEED_BRANCH, "branch")
    base, base_what = event_base()
    check_ancestor(api, run["head_sha"], base, base_what)

    prefix = f"warm-seed-{runner_os()}-"
    arts = [a for a in api.get(f"actions/runs/{run['id']}/artifacts?per_page=100")["artifacts"]
            if a["name"].startswith(prefix)]
    by_name = {a["name"][len(prefix):]: a for a in arts}
    if len(by_name) != len(arts):
        raise Miss(f"duplicate {prefix}* artifacts")
    for a in arts:
        if a.get("expired") or (a.get("workflow_run") or {}).get("id") != run["id"] \
                or not (a.get("digest") or "").startswith("sha256:"):
            raise Miss(f"artifact {a['name']} is expired, foreign or undigested")
    if "manifest" not in by_name:
        raise Miss(f"seed run {run['id']} has no {prefix}manifest")
    download(api, by_name["manifest"], work / "manifest.zip")
    zf, src = open_member(work / "manifest.zip", MANIFEST)
    with zf, src:
        manifest = json.load(src)
    check_manifest(manifest, run, root, toolchain(), os.environ)
    parts = {p["name"]: p for p in manifest["parts"]}
    if set(parts) != set(by_name) - {"manifest"}:
        raise Miss(f"artifacts {sorted(by_name)} do not match manifest parts {sorted(parts)}")
    targets = [p for p in parts.values() if p["kind"] == "target"]
    home_part = next(p for p in parts.values() if p["kind"] == "cargo-home")
    vol_part = next((p for p in parts.values() if p["kind"] == "volume"), None) if WINDOWS else None
    now = time.time()

    # Disk: target parts raw + their zips in flight + the volume image + the compile; the
    # cargo-home tar goes to CARGO_HOME, a different volume on Windows, checked on its own.
    home = cargo_home()
    home.mkdir(parents=True, exist_ok=True)
    root_need = sum(p["raw_bytes"] + p["bytes"] for p in targets) + HEADROOM
    if vol_part:
        root_need += vol_part["bytes"] + vol_part["image_bytes"]
    home_need = home_part["raw_bytes"] + home_part["bytes"] + (1 << 30)
    same_volume = os.stat(home).st_dev == os.stat(root).st_dev
    if same_volume:
        root_need += home_need
    elif shutil.disk_usage(home).free < home_need:
        raise Miss(f"disk: CARGO_HOME has {gib(shutil.disk_usage(home).free)} free, needs {gib(home_need)}")
    if shutil.disk_usage(root).free < root_need:
        raise Miss(f"disk: {gib(shutil.disk_usage(root).free)} free, needs {gib(root_need)}")

    staging, home_staging = root / ".warm-staging", home / ".warm-staging"
    state["cleanup"] = [staging, home_staging]

    def fetch(part: dict) -> float:
        start = time.monotonic()
        zpath = work / f"{part['name']}.zip"
        download(api, by_name[part["name"]], zpath)
        zf, src = open_member(zpath, part["file"])
        with zf, src:
            extract(src, staging if part["kind"] == "target" else home_staging, part["sha256"], part["file"])
        zpath.unlink()
        return time.monotonic() - start

    start = time.monotonic()
    registry = "tar"
    with concurrent.futures.ThreadPoolExecutor(len(targets) + 1) as pool:
        futures = {pool.submit(fetch, p): p["name"] for p in targets}
        if vol_part:
            volume = state["volume"] = Volume(work, home / "registry")
            try:
                volume.mount(api, by_name[vol_part["name"]], vol_part, work)
                registry = "volume"
                log(f"warm-ci: registry volume mounted at {volume.reg} in {time.monotonic() - start:.1f}s")
            except Exception as e:  # noqa: BLE001 - any volume doubt falls back to the tar part
                volume.undo()
                log(f"::warning::warm-ci: registry volume not used, restoring the registry tar: {' '.join(str(e).split())}")
        if registry == "tar":
            futures[pool.submit(fetch, home_part)] = home_part["name"]
        errors = []
        for fut in concurrent.futures.as_completed(futures):
            try:
                log(f"warm-ci: {futures[fut]} restored in {fut.result():.1f}s")
            except Exception as e:  # noqa: BLE001 - network, ENOSPC, digest: all misses
                errors.append(f"{futures[fut]}: {e}")
    if errors:
        raise Miss("; ".join(errors))
    if sorted(os.listdir(staging)) != ["target"]:
        raise Miss(f"target parts hold {sorted(os.listdir(staging))}")
    allowed = tuple(f"target/{p.name}/{k}" for p in (staging / "target").iterdir() for k in PROFILE_KEEP)
    n_target, newest = check_staged(staging, allowed)
    if n_target != sum(p["files"] for p in targets):
        raise Miss(f"target parts hold {n_target} files, manifest {sum(p['files'] for p in targets)}")
    if registry == "tar":
        n_home, _ = check_staged(home_staging, CARGO_HOME_PARTS)
        if n_home != home_part["files"]:
            raise Miss(f"cargo-home part holds {n_home} files, manifest {home_part['files']}")
    seconds = time.monotonic() - start

    # Commit. From here a failure is a job failure, not a miss: state is half-moved.
    state["committed"] = True
    os.replace(staging / "target", root / "target")
    pruned = prune_target(root / "target")
    if registry == "tar":
        for part in CARGO_HOME_PARTS:
            src_dir = home_staging / part
            if src_dir.exists():
                dst = home / part
                if dst.exists():
                    shutil.rmtree(dst)
                dst.parent.mkdir(parents=True, exist_ok=True)
                os.replace(src_dir, dst)
    # Changed sources must be newer than every restored output, whatever the clock skew.
    same, others, removed = restamp(root, manifest["files"], manifest["modes"], max(now, newest) + 2)
    log(f"warm-ci: seed {manifest['sha']} (run {run['id']}) is an ancestor of the {base_what} {base}")
    log(f"warm-ci: {same} files unchanged since the seed, {len(others)} changed or new, {len(removed)} removed; "
        f"pruned {pruned} uplifted target entries")
    for rel in others:
        log(f"  changed/new: {rel}")
    for rel in removed:
        log(f"  removed: {rel}")
    return {"hit": "true", "registry": registry, "seed-sha": manifest["sha"], "changed": str(len(others)),
            "removed": str(len(removed)), "seconds": f"{seconds:.1f}"}


def cmd_restore(args: argparse.Namespace) -> int:
    work = Path(tempfile.mkdtemp(prefix="warm-ci-", dir=os.environ.get("RUNNER_TEMP")))
    state: dict = {}
    try:
        out = restore(args, work, state)
        log(f"::notice::warm-ci hit: seed {out['seed-sha']} (run {args.seed_run}), registry {out['registry']}, "
            f"{out['changed']} changed and {out['removed']} removed files, restored in {out['seconds']}s")
    except Exception as e:  # noqa: BLE001 - every failure before the commit is a miss
        if state.get("committed"):
            raise
        if "volume" in state:
            state["volume"].undo()
        reason = " ".join(f"{e if isinstance(e, Miss) else f'{type(e).__name__}: {e}'}".split())
        log(f"::warning::warm-ci miss, building with the production caches: {reason}")
        out = {"hit": "false", "registry": "", "seed-sha": "", "changed": "", "removed": "", "seconds": ""}
    finally:
        for d in state.get("cleanup", []):
            shutil.rmtree(d, ignore_errors=True)
        shutil.rmtree(work, ignore_errors=True)
    write_outputs(**out)
    return 0


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--root", default=os.environ.get("GITHUB_WORKSPACE", "."))
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("stamp", help="seed: date sources T0 and record them (before the build)")
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_stamp)
    sub.add_parser("build", help="seed: compile the warm lanes' compile set").set_defaults(fn=cmd_build)
    k = sub.add_parser("pack", help="seed: verify the sources and pack target, registry (and volume)")
    k.add_argument("--out", required=True)
    k.set_defaults(fn=cmd_pack)
    r = sub.add_parser("restore", help="consumer: verify and restore a seed run, or miss")
    r.add_argument("--seed-run", default="")
    r.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    r.add_argument("--token", default=os.environ.get("GH_TOKEN", ""))
    r.add_argument("--api-url", default=os.environ.get("GITHUB_API_URL", "https://api.github.com"))
    r.set_defaults(fn=cmd_restore)
    args = p.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
