#!/usr/bin/env python3
"""Windows Cargo registry as a mounted NTFS volume (warm-CI experiment, branch-only, never published).

The warm seed's `cargo-home` part (48.6k small files, ~1.2 GiB raw) takes ~93 s to unpack with
GNU tar on a hosted Windows runner while the four target parts are done after ~33 s. Small-file
creation on NTFS is the cost, so the producer pays it once: it unpacks the pinned seed's
registry, copies it into a fresh dynamically expanding NTFS VHDX and ships the image (zstd).
A consumer verifies everything, writes the image to its own local disk (one big sequential
file), attaches it and mounts its single volume as a folder at `$CARGO_HOME/registry`, the
path the seed was built with. Cargo sees the same relative paths, bytes and file times.

Trust chain (any break is a miss; nothing is mounted before every digest matched):
  seed run 47701592294-style provenance (warm-target.check_run/check_carrier, product ancestry)
  -> seed manifest artifact digest -> cargo-home artifact digest -> part stream sha256
  -> producer: regular files under registry/{index,cache,src} only, file count and bytes == seed
  -> volume listing (path, size, mtime_ns) and content sha256 == the unpacked tar
  -> regvolume.json + registry.vhdx.zst in one artifact of THIS run, digest == producer job output
  -> consumer: seed identity recomputed from the seed run == regvolume.json; zst and vhdx sha256
  -> mount: NTFS, label, no drive letter, realpath stays under $CARGO_HOME/registry.

The image is a private copy on the consumer's disk: mounting it writable cannot change the
artifact (or any shared base). Nothing here holds credentials: only registry/{index,cache,src}
are imaged; $CARGO_HOME/bin, credentials and config are never read.

Subcommands:
  produce  --out DIR ...      (Windows) seed cargo-home part -> verified NTFS VHDX + manifest
  mount    ...                (Windows) verify + attach + mount at $CARGO_HOME/registry
  unmount                     (Windows) detach the image mounted by `mount`
  tree     --path DIR         listing / content digests of a registry tree (A/B equality proof)
  checks   --root DIR         cargo metadata --offline, full-fresh compile set, registry compile, write probe
  unittest                    local tests (no mounts, no cargo)
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from pathlib import Path


def _load_warm_target():
    spec = importlib.util.spec_from_file_location("warm_target", Path(__file__).with_name("warm-target.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wt = _load_warm_target()
Miss = wt.Miss
log = wt.log

SCHEMA = 1
OS = "windows"
ARTIFACT = "warm-regvolume-windows"
MANIFEST = "regvolume.json"
IMAGE = "registry.vhdx"
IMAGE_ZST = "registry.vhdx.zst"
PART_FILE = "cargo-home.tar.zst"
LABEL = "cargoreg"
ZSTD_LEVEL = 3
# The registry directories a seed's cargo-home part may hold (warm-target's contract).
REG_DIRS = tuple(sorted(p.split("/", 1)[1] for p in wt.CARGO_HOME_PARTS if p.startswith("registry/")))
# NTFS creates these at a volume root; they are skipped at the root only, never below it.
VOLUME_SYSTEM = frozenset({"System Volume Information", "$RECYCLE.BIN"})
REPARSE = 0x400  # FILE_ATTRIBUTE_REPARSE_POINT: symlinks, junctions, mount points
WINDOWS = os.name == "nt"
STATE = "regvolume-state.json"  # what `mount` attached, for `unmount`


def write_outputs(**values: object) -> None:
    wt.write_outputs(**{k.replace("_", "-"): str(v) for k, v in values.items()})


def tool_digest() -> dict[str, str]:
    return {p.name: wt.file_hash(p) for p in (Path(__file__).resolve(), Path(wt.__file__).resolve())}


# ---------------------------------------------------------------- registry trees


def scan(top: Path, volume: bool = False) -> list[tuple[str, int, int]]:
    """Sorted (relative posix path, size, mtime_ns) of every file below a registry root.

    The root holds only index/cache/src directories (plus NTFS's own directories when it is
    a volume root); below them only plain directories and regular files: no symlinks,
    junctions or other reparse points, devices, sockets or FIFOs.
    """
    top_s = str(top)
    stack: list[os.DirEntry] = []
    with os.scandir(top) as it:
        for e in it:
            if volume and e.name in VOLUME_SYSTEM and e.is_dir(follow_symlinks=False):
                continue
            if e.name not in REG_DIRS or not e.is_dir(follow_symlinks=False):
                raise Miss(f"unexpected {e.name!r} at the registry root {top}")
            stack.append(e)
    out = []
    while stack:
        e = stack.pop()
        st = e.stat(follow_symlinks=False)
        rel = e.path[len(top_s) + 1:].replace(os.sep, "/")
        if e.is_symlink() or getattr(st, "st_file_attributes", 0) & REPARSE:
            raise Miss(f"link or reparse point {rel} in the registry")
        if stat.S_ISDIR(st.st_mode):
            with os.scandir(e.path) as it:
                stack.extend(it)
        elif stat.S_ISREG(st.st_mode):
            out.append((rel, st.st_size, st.st_mtime_ns))
        else:
            raise Miss(f"special file {rel} in the registry")
    return sorted(out)


def listing_digest(entries: list[tuple[str, int, int]]) -> str:
    h = hashlib.sha256()
    for rel, size, mtime in entries:
        h.update(f"{rel}\t{size}\t{mtime}\n".encode())
    return h.hexdigest()


def content_digest(top: Path, entries: list[tuple[str, int, int]]) -> str:
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        hashes = pool.map(lambda e: wt.file_hash(top / e[0]), entries)
        h = hashlib.sha256()
        for (rel, _, _), fh in zip(entries, hashes):
            h.update(f"{rel}\t{fh}\n".encode())
    return h.hexdigest()


def summarize(top: Path, entries: list[tuple[str, int, int]]) -> dict:
    return {"files": len(entries), "bytes": sum(e[1] for e in entries),
            "listing_sha256": listing_digest(entries), "content_sha256": content_digest(top, entries)}


def first_difference(a: list, b: list) -> str:
    sa, sb = set(a), set(b)
    only_a, only_b = sorted(sa - sb)[:3], sorted(sb - sa)[:3]
    return f"only in source {only_a}, only in copy {only_b}"


# ---------------------------------------------------------------- provenance


def seed_problems(m: dict, run: dict, seed_sha: str) -> list[str]:
    home = str(wt.cargo_home())
    checks = {
        f"stamp format {wt.FORMAT}": m.get("format") == wt.FORMAT,
        f"seed_schema {wt.SEED_SCHEMA}": m.get("seed_schema") == wt.SEED_SCHEMA,
        "manifest seed_run == run id": str(m.get("seed_run")) == str(run.get("id")),
        "manifest carrier_sha == run head_sha": bool(run.get("head_sha")) and m.get("carrier_sha") == run.get("head_sha"),
        "manifest seed_attempt == run_attempt": str(m.get("seed_attempt") or "") == str(run.get("run_attempt") or ""),
        f"manifest product == {seed_sha}": bool(seed_sha) and m.get("sha") == seed_sha,
        f"manifest os == {OS}": m.get("os") == OS,
        f"manifest cargo_home == {home}": wt.norm(m.get("cargo_home") or "") == wt.norm(home),
    }
    return [k for k, ok in checks.items() if not ok]


def check_artifact(a: dict, run_id: int) -> None:
    if a.get("expired"):
        raise Miss(f"artifact {a['name']} expired")
    if (a.get("workflow_run") or {}).get("id") != run_id:
        raise Miss(f"artifact {a['name']} is not from run {run_id}")
    if not (a.get("digest") or "").startswith("sha256:"):
        raise Miss(f"artifact {a['name']} has no sha256 digest")


def seed_preflight(api, args: argparse.Namespace, workdir: Path) -> tuple[dict, dict]:
    """Validate the pinned seed run exactly like warm-target and return (identity, cargo-home artifact)."""
    if not str(args.seed_run).isdigit():
        raise Miss(f"seed-run must be a run ID, got {args.seed_run!r}")
    run = api.get(f"actions/runs/{args.seed_run}")
    wt.check_run(run, args.repo, set(args.trusted_branches))
    wt.check_carrier(api, run)
    prefix = f"warm-seed-{OS}-"
    arts = [a for a in api.get(f"actions/runs/{run['id']}/artifacts?per_page=100")["artifacts"]
            if a["name"].startswith(prefix)]
    by_name = {a["name"]: a for a in arts}
    if len(by_name) != len(arts):
        raise Miss(f"duplicate {prefix}* artifacts")
    for name in (prefix + "manifest", prefix + "cargo-home"):
        if name not in by_name:
            raise Miss(f"seed run {run['id']} has no {name} artifact")
        check_artifact(by_name[name], run["id"])
    m = wt.download_manifest(api, by_name[prefix + "manifest"], workdir)
    problems = seed_problems(m, run, args.seed_sha)
    parts = [p for p in m.get("seed_parts") or [] if p.get("base") == "cargo-home"]
    if len(parts) != 1 or parts[0].get("file") != PART_FILE:
        problems.append(f"expected one cargo-home part {PART_FILE}, manifest has {parts}")
    if problems:
        raise Miss("seed manifest: " + "; ".join(problems))
    base = os.environ.get("GITHUB_SHA", "")
    if base:
        wt.check_ancestry(api, m["sha"], base)
    part, part_art = parts[0], by_name[prefix + "cargo-home"]
    identity = {
        "run": run["id"], "attempt": run.get("run_attempt"), "carrier_sha": run["head_sha"],
        "branch": run.get("head_branch"), "sha": m["sha"], "image": m.get("image"),
        "cargo_home": m["cargo_home"], "manifest_digest": by_name[prefix + "manifest"]["digest"],
        "part_digest": part_art["digest"], "part_sha256": part["sha256"],
        "files": part["files"], "raw_bytes": part["raw_bytes"],
    }
    return identity, part_art


def download(api, art: dict, dest: Path) -> int:
    """Stream an artifact zip to dest; its sha256 must equal the API digest."""
    h, n = hashlib.sha256(), 0
    with api.open(art["archive_download_url"]) as r, open(dest, "wb") as f:
        while block := r.read(8 << 20):
            h.update(block)
            f.write(block)
            n += len(block)
    if f"sha256:{h.hexdigest()}" != art["digest"]:
        raise Miss(f"artifact {art['name']} digest sha256:{h.hexdigest()} != {art['digest']}")
    return n


def require_members(zf: zipfile.ZipFile, expected: list[str], name: str) -> None:
    infos = zf.infolist()
    if sorted(i.filename for i in infos) != sorted(expected) or any(i.is_dir() for i in infos):
        raise Miss(f"artifact {name} holds {zf.namelist()}, expected {sorted(expected)}")


def producer_artifact(api, args: argparse.Namespace) -> dict:
    """The regvolume artifact of THIS workflow run, uploaded by the named, successful producer job."""
    run_id, attempt, head = int(os.environ["GITHUB_RUN_ID"]), os.environ.get("GITHUB_RUN_ATTEMPT", "1"), os.environ["GITHUB_SHA"]
    arts = api.get(f"actions/runs/{run_id}/artifacts?name={ARTIFACT}&per_page=100")["artifacts"]
    if len(arts) != 1:
        raise Miss(f"run {run_id} has {len(arts)} {ARTIFACT} artifacts, expected 1")
    a = arts[0]
    check_artifact(a, run_id)
    if (a.get("workflow_run") or {}).get("head_sha") != head:
        raise Miss(f"artifact {ARTIFACT} head_sha {a['workflow_run'].get('head_sha')} != {head}")
    if not args.artifact_digest or a["digest"] != "sha256:" + args.artifact_digest.removeprefix("sha256:"):
        raise Miss(f"artifact {ARTIFACT} digest {a['digest']} != producer job output {args.artifact_digest!r}")
    jobs = api.get(f"actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100")["jobs"]
    mine = [j for j in jobs if j.get("name") == args.producer_job]
    if len(mine) != 1 or (mine[0].get("status"), mine[0].get("conclusion")) != ("completed", "success") \
            or mine[0].get("head_sha") != head:
        raise Miss(f"producer job {args.producer_job!r} is not one successful job of this run attempt: "
                   f"{[(j.get('name'), j.get('status'), j.get('conclusion')) for j in mine]}")
    return a


def manifest_problems(man: dict, seed: dict) -> list[str]:
    prod = man.get("producer") or {}
    image = man.get("image") or {}
    checks = {
        f"schema {SCHEMA}": man.get("schema") == SCHEMA,
        "seed identity == pinned seed run (recomputed here)": man.get("seed") == seed,
        "producer run == this run": str(prod.get("run_id")) == os.environ.get("GITHUB_RUN_ID"),
        "producer attempt == this attempt": str(prod.get("run_attempt")) == os.environ.get("GITHUB_RUN_ATTEMPT", "1"),
        "producer commit == this commit": prod.get("sha") == os.environ.get("GITHUB_SHA"),
        "producer tooling == this tooling": prod.get("tool_digest") == tool_digest(),
        f"image {IMAGE_ZST}, NTFS {LABEL}": (image.get("zst_file"), image.get("filesystem"), image.get("label"))
        == (IMAGE_ZST, "NTFS", LABEL),
        "tree == seed part (files, bytes)": ((man.get("tree") or {}).get("files"), (man.get("tree") or {}).get("bytes"))
        == (seed.get("files"), seed.get("raw_bytes")),
    }
    return [k for k, ok in checks.items() if not ok]


# ---------------------------------------------------------------- streams


def unzstd(src, dest: Path) -> tuple[str, str, int]:
    """Decompress a zstd stream to dest; return (input sha256, output sha256, output bytes)."""
    z = subprocess.Popen(["zstd", "-q", "-d", "-c"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    hin, hout, n = hashlib.sha256(), hashlib.sha256(), 0
    fed = []

    def feed() -> None:
        try:
            while block := src.read(8 << 20):
                hin.update(block)
                z.stdin.write(block)
            fed.append(True)
        except (BrokenPipeError, OSError):
            pass
        finally:
            try:
                z.stdin.close()
            except (BrokenPipeError, OSError):
                pass

    t = threading.Thread(target=feed, daemon=True)
    t.start()
    with open(dest, "wb") as f:
        while block := z.stdout.read(8 << 20):
            hout.update(block)
            f.write(block)
            n += len(block)
    t.join()
    if z.wait() or not fed:
        raise Miss(f"zstd -d failed ({z.returncode}) for {dest.name}")
    return hin.hexdigest(), hout.hexdigest(), n


# ---------------------------------------------------------------- Windows volume plumbing


def powershell(script: str, **env: str) -> str:
    e = dict(os.environ)
    e.update({f"RV_{k.upper()}": v for k, v in env.items()})
    p = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                        "-Command", script], env=e, capture_output=True, text=True)
    if p.returncode:
        raise Miss(f"powershell exit {p.returncode}: {' '.join((p.stderr or p.stdout).split())[-1500:]}")
    return p.stdout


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
[pscustomobject]@{ disk = $disk.Number; partition = $p.PartitionNumber; style = [string]$disk.PartitionStyle;
  access_paths = @($p.AccessPaths); filesystem = [string]$v.FileSystem; label = [string]$v.FileSystemLabel;
  size = $v.Size; free = $v.SizeRemaining; read_only = [bool]$disk.IsReadOnly } | ConvertTo-Json -Compress
"""

DETACH_PS = r"""
$ErrorActionPreference = 'Stop'
$disk = Get-DiskImage -ImagePath $env:RV_IMAGE | Get-Disk
foreach ($p in @(Get-Partition -DiskNumber $disk.Number)) {
  if (@($p.AccessPaths) -contains $env:RV_MOUNT) {
    Remove-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $p.PartitionNumber -AccessPath $env:RV_MOUNT
  }
}
Dismount-DiskImage -ImagePath $env:RV_IMAGE | Out-Null
"""


def mount_arg(path: Path) -> str:
    return str(path).rstrip("\\") + "\\"  # Add-PartitionAccessPath wants a trailing separator


def create_vhdx(image: Path, max_mb: int) -> None:
    """diskpart (built in; New-VHD needs the Hyper-V module, absent on hosted runners)."""
    script = image.with_suffix(".diskpart")
    script.write_text(f'create vdisk file="{image}" maximum={max_mb} type=expandable\n', encoding="utf-8")
    p = subprocess.run(["diskpart", "/s", str(script)], capture_output=True, text=True)
    if p.returncode or not image.is_file():
        raise Miss(f"diskpart create vdisk exit {p.returncode}: {' '.join(p.stdout.split())[-1500:]}")


def attach(image: Path, mnt: Path, fresh: bool) -> dict:
    info = json.loads(powershell(ATTACH_PS, image=str(image), mount=mount_arg(mnt), label=LABEL,
                                 format="1" if fresh else "0"))
    paths = info.get("access_paths") or []
    if isinstance(paths, str):
        paths = [paths]
    problems = []
    if not any(wt.norm(a) == wt.norm(mount_arg(mnt)) for a in paths):
        problems.append(f"not mounted at {mnt}: {paths}")
    if any(len(a) == 3 and a[1:] == ":\\" for a in paths):
        problems.append(f"volume has a drive letter: {paths}")
    if (info.get("filesystem"), info.get("label"), info.get("read_only")) != ("NTFS", LABEL, False):
        problems.append(f"volume {info}")
    if problems:
        raise Miss("attach: " + "; ".join(problems))
    return info


def detach(image: Path, mnt: Path) -> None:
    powershell(DETACH_PS, image=str(image), mount=mount_arg(mnt))


def copy_tree(src: Path, dst: Path) -> None:
    """robocopy keeps file data, attributes and 100 ns NTFS times (/COPY:DAT, /DCOPY:DAT)."""
    def one(d: str) -> None:
        p = subprocess.run(["robocopy", str(src / d), str(dst / d), "/E", "/COPY:DAT", "/DCOPY:DAT", "/XJ",
                            "/R:0", "/W:0", "/MT:16", "/NFL", "/NDL", "/NP", "/NJH"], capture_output=True, text=True)
        if p.returncode >= 8:  # 0-7 are success codes
            raise Miss(f"robocopy {d} exit {p.returncode}: {' '.join(p.stdout.split())[-1500:]}")
        log(f"robocopy {d}: {' '.join(p.stdout.split())[-400:]}")

    with concurrent.futures.ThreadPoolExecutor(len(REG_DIRS)) as pool:
        list(pool.map(one, [d for d in REG_DIRS if (src / d).is_dir()]))


# ---------------------------------------------------------------- produce


def api_from(args: argparse.Namespace):
    if not args.repo or not args.token:
        raise SystemExit("::error::warm-regvolume: GITHUB_REPOSITORY and GH_TOKEN are required")
    return wt.Api(args.repo, args.token, args.api_url)


def cmd_produce(args: argparse.Namespace) -> int:
    if not WINDOWS:
        sys.exit("::error::produce needs a Windows runner (diskpart, Storage module)")
    out = Path(args.out).resolve()
    if out.exists() and any(out.iterdir()):
        sys.exit(f"::error::{out} is not empty")
    out.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="regvolume-produce-", dir=os.environ.get("RUNNER_TEMP")))
    timings: dict[str, float] = {}
    clock = time.monotonic()

    def lap(name: str) -> None:
        nonlocal clock
        now = time.monotonic()
        timings[name] = round(now - clock, 2)
        clock = now
        log(f"warm-regvolume: {name} {timings[name]}s")

    try:
        api = api_from(args)
        seed, part_art = seed_preflight(api, args, work)
        lap("preflight")
        zpath = work / "cargo-home.zip"
        download(api, part_art, zpath)
        lap("download")
        staging = work / "staging"
        with zipfile.ZipFile(zpath) as zf:
            require_members(zf, [PART_FILE], part_art["name"])
            with zf.open(PART_FILE) as src:
                wt.extract(src, staging, seed["part_sha256"], PART_FILE)
        zpath.unlink()
        lap("extract")
        if sorted(os.listdir(staging)) != ["registry"]:
            raise Miss(f"cargo-home part holds {sorted(os.listdir(staging))}; only registry/ can be imaged")
        n, _ = wt.check_staged(staging, wt.CARGO_HOME_PARTS)
        src = staging / "registry"
        entries = scan(src)
        raw = sum(e[1] for e in entries)
        if (n, len(entries), raw) != (seed["files"], seed["files"], seed["raw_bytes"]):
            raise Miss(f"unpacked {n}/{len(entries)} files, {raw} bytes; seed lists {seed['files']}, {seed['raw_bytes']}")
        tree = summarize(src, entries)
        lap("inspect")

        image, mnt = work / IMAGE, work / "mnt"
        mnt.mkdir()
        # Dynamic: only written blocks take space. Room for cluster slack, MFT and the
        # consumer's own registry writes; never sized to the runner.
        max_mb = -(-(raw * 5 // 4 + len(entries) * 8192 + (2 << 30)) // (1 << 20))
        create_vhdx(image, max_mb)
        info = attach(image, mnt, fresh=True)
        lap("create")
        try:
            copy_tree(src, mnt)
            lap("copy")
            vol = scan(mnt, volume=True)
            if vol != entries:
                raise Miss("volume listing differs from the unpacked part: " + first_difference(entries, vol))
            vol_tree = summarize(mnt, vol)
            if vol_tree != tree:
                raise Miss(f"volume {vol_tree} != unpacked {tree}")
            usage = shutil.disk_usage(mnt)
            lap("verify")
        finally:
            detach(image, mnt)
        lap("detach")

        image_sha, image_bytes = wt.file_hash(image), image.stat().st_size
        zst = out / IMAGE_ZST
        p = subprocess.run(["zstd", "-q", "-f", f"-{ZSTD_LEVEL}", "-T0", "-o", str(zst), str(image)])
        if p.returncode:
            raise Miss(f"zstd exit {p.returncode}")
        zst_sha, zst_bytes = wt.file_hash(zst), zst.stat().st_size
        lap("compress")
        manifest = {
            "schema": SCHEMA,
            "seed": seed,
            "tree": tree,
            "image": {"file": IMAGE, "bytes": image_bytes, "sha256": image_sha, "zst_file": IMAGE_ZST,
                      "zst_bytes": zst_bytes, "zst_sha256": zst_sha, "zstd_level": ZSTD_LEVEL,
                      "max_mb": max_mb, "format": "VHDX dynamic", "style": info.get("style"),
                      "filesystem": "NTFS", "label": LABEL, "volume_size": info.get("size"),
                      "volume_used": usage.used},
            "producer": {"run_id": os.environ.get("GITHUB_RUN_ID"), "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
                         "sha": os.environ.get("GITHUB_SHA"), "job": os.environ.get("GITHUB_JOB"),
                         "image_os": os.environ.get("ImageOS", ""), "image_version": os.environ.get("ImageVersion", ""),
                         "tool_digest": tool_digest()},
            "timings": timings,
        }
        (out / MANIFEST).write_text(json.dumps(manifest, indent=1, sort_keys=True), encoding="utf-8")
    except Miss as e:
        log(f"::error::warm-regvolume produce: {' '.join(str(e).split())}")
        return 1
    log(json.dumps(manifest, indent=1, sort_keys=True))
    log(f"WARM-REGVOLUME: produced files={tree['files']} raw={wt.gib(tree['bytes'])} vhdx={wt.gib(image_bytes)} "
        f"zst={wt.gib(zst_bytes)} seconds={sum(timings.values()):.1f}")
    write_outputs(listing=tree["listing_sha256"], content=tree["content_sha256"], files=tree["files"],
                  vhdx_bytes=image_bytes, zst_bytes=zst_bytes, seconds=f"{sum(timings.values()):.1f}")
    return 0


# ---------------------------------------------------------------- mount


def is_reparse(path: Path) -> bool:
    st = os.lstat(path)
    return stat.S_ISLNK(st.st_mode) or bool(getattr(st, "st_file_attributes", 0) & REPARSE)


def prepare_mount_point(reg: Path) -> Path | None:
    """An empty directory at reg; anything already there is moved aside (never deleted)."""
    if os.path.lexists(reg):
        if is_reparse(reg) or not reg.is_dir():
            raise Miss(f"{reg} is already a link, mount point or file")
        if any(reg.iterdir()):
            aside = reg.with_name(f"{reg.name}.pre-regvolume-{os.environ.get('GITHUB_RUN_ID', 'local')}")
            if os.path.lexists(aside):
                raise Miss(f"{aside} exists")
            os.replace(reg, aside)
            reg.mkdir()
            log(f"warm-regvolume: moved the image's {reg} aside to {aside}")
            return aside
        return None
    reg.mkdir(parents=True)
    return None


def undo_mount_point(reg: Path, aside: Path | None) -> None:
    try:
        reg.rmdir()  # only an empty directory (or a detached mount point) goes
    except OSError as e:
        log(f"warm-regvolume: leaving {reg}: {e}")
    if aside and not os.path.lexists(reg):
        os.replace(aside, reg)


def check_mounted(reg: Path) -> None:
    top = sorted(n for n in os.listdir(reg) if n not in VOLUME_SYSTEM)
    if top != list(REG_DIRS):
        raise Miss(f"mounted registry root holds {top}, expected {list(REG_DIRS)}")
    # std::fs::canonicalize and Python's realpath both resolve through
    # GetFinalPathNameByHandleW(VOLUME_NAME_DOS): a folder-mounted volume without a drive
    # letter must still resolve to the path the seed was built with.
    for d in REG_DIRS:
        real = os.path.realpath(reg / d, strict=True)
        if wt.norm(real) != wt.norm(reg / d):
            raise Miss(f"realpath({reg / d}) = {real}: paths would differ from the seed's")


def cmd_mount(args: argparse.Namespace) -> int:
    reg = wt.cargo_home() / "registry"
    work = Path(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir()) / "regvolume"
    image = work / IMAGE
    timings: dict[str, float] = {}
    start = clock = time.monotonic()
    aside, prepared, attached = None, False, False

    def lap(name: str) -> None:
        nonlocal clock
        now = time.monotonic()
        timings[name] = round(now - clock, 2)
        clock = now

    try:
        if not WINDOWS:
            raise Miss("registry volumes are Windows-only")
        if work.exists():
            raise Miss(f"{work} exists (mount runs once per job)")
        work.mkdir(parents=True)
        api = api_from(args)
        seed, _ = seed_preflight(api, args, work)
        art = producer_artifact(api, args)
        lap("preflight")
        zpath = work / "regvolume.zip"
        download(api, art, zpath)
        lap("download")
        with zipfile.ZipFile(zpath) as zf:
            require_members(zf, [IMAGE_ZST, MANIFEST], ARTIFACT)
            man = json.loads(zf.read(MANIFEST))
            problems = manifest_problems(man, seed)
            if problems:
                raise Miss("regvolume manifest: " + "; ".join(problems))
            with zf.open(IMAGE_ZST) as src:
                zsha, sha, n = unzstd(src, image)
        zpath.unlink()
        im = man["image"]
        if (zsha, sha, n) != (im["zst_sha256"], im["sha256"], im["bytes"]):
            raise Miss(f"image digests {zsha}/{sha}/{n} != manifest {im['zst_sha256']}/{im['sha256']}/{im['bytes']}")
        lap("decompress")
        aside = prepare_mount_point(reg)
        prepared = True
        attached = True  # from here a failure must try to detach
        info = attach(image, reg, fresh=False)
        check_mounted(reg)
        lap("mount")
        (work / STATE).write_text(json.dumps({"image": str(image), "mount": str(reg), "aside": str(aside or "")}),
                                  encoding="utf-8")
    except Miss as e:
        reason = " ".join(str(e).split())
        if attached:
            try:
                detach(image, reg)
            except Miss as d:
                log(f"warm-regvolume: detach after failure: {d}")
        if prepared:
            undo_mount_point(reg, aside)
        log(f"::warning::warm-regvolume miss: {reason}")
        log(f"WARM-REGVOLUME: miss reason={reason}")
        write_outputs(reg_hit="false", reg_reason=reason)
        return 1 if args.require_hit else 0
    total = time.monotonic() - start
    log(f"warm-regvolume: {json.dumps(timings)} volume {info}")
    log(f"WARM-REGVOLUME: hit files={man['tree']['files']} zst={wt.gib(im['zst_bytes'])} vhdx={wt.gib(im['bytes'])} "
        f"seconds={total:.1f} " + " ".join(f"{k}={v}" for k, v in timings.items()))
    write_outputs(reg_hit="true", reg_reason="mounted", reg_seconds=f"{total:.1f}",
                  **{f"reg_{k}_seconds": v for k, v in timings.items()})
    return 0


def cmd_unmount(_: argparse.Namespace) -> int:
    state = Path(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir()) / "regvolume" / STATE
    if not state.is_file():
        log("warm-regvolume: nothing mounted")
        return 0
    s = json.loads(state.read_text(encoding="utf-8"))
    detach(Path(s["image"]), Path(s["mount"]))
    undo_mount_point(Path(s["mount"]), Path(s["aside"]) if s["aside"] else None)
    state.unlink()
    log(f"warm-regvolume: detached {s['image']} from {s['mount']}")
    return 0


# ---------------------------------------------------------------- A/B evidence


def cmd_tree(args: argparse.Namespace) -> int:
    start = time.monotonic()
    top = Path(args.path)
    entries = scan(top, volume=args.volume)
    t = summarize(top, entries)
    t["seconds"] = round(time.monotonic() - start, 1)
    log(f"WARM-REGVOLUME-TREE: {top} {json.dumps(t, sort_keys=True)}")
    write_outputs(listing=t["listing_sha256"], content=t["content_sha256"], files=t["files"], bytes=t["bytes"])
    return 0


def timed(cmd: list[str], env: dict | None = None) -> tuple[subprocess.CompletedProcess, float]:
    start = time.monotonic()
    p = subprocess.run(cmd, env=env, capture_output=True, encoding="utf-8")
    return p, round(time.monotonic() - start, 1)


def cmd_checks(args: argparse.Namespace) -> int:
    """Cargo on the restored registry, same in both arms (run from the product root)."""
    failures: list[str] = []
    results: dict[str, object] = {}

    def expect(ok: bool, what: str) -> None:
        log(f"{'PASS' if ok else 'FAIL'} {what}")
        if not ok:
            failures.append(what)

    os.chdir(args.root)
    p, secs = timed(["cargo", "metadata", "--locked", "--offline", "--format-version", "1"])
    pkgs = len(json.loads(p.stdout)["packages"]) if p.returncode == 0 else 0
    results.update(metadata_seconds=secs, metadata_packages=pkgs)
    expect(p.returncode == 0 and pkgs > 0, f"cargo metadata --locked --offline ({secs}s, {pkgs} packages) {p.stderr[-800:]}")

    # Native staleness: with the seed's target restored on the seed product, cargo must
    # find every unit fresh. A registry path, mtime or content cargo tracks that differs
    # from the seed's would show up here as Dirty/Compiling.
    start = time.monotonic()
    rep = wt.cargo_report(wt.TEST_SET + ["--offline"])
    secs = round(time.monotonic() - start, 1)
    results.update(fresh_seconds=secs, fresh_packages=len(rep["fresh"]), fresh_compiled=len(rep["compiled"]))
    expect(rep["status"] == 0, f"compile set (--offline) exits 0 ({secs}s)")
    expect(not rep["compiled"], f"nothing recompiled after restore (compiled {rep['compiled']}, dirty {rep['dirty']})")
    expect(len(rep["fresh"]) > 0, f"{len(rep['fresh'])} packages fresh")

    # Real rustc + build-script reads of registry sources, cold, in a scratch target.
    scratch = Path(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir()) / f"regvolume-compile-{os.getpid()}"
    env = dict(os.environ, CARGO_TARGET_DIR=str(scratch), CARGO_BUILD_BUILD_DIR=str(scratch / "build"),
               CARGO_TERM_COLOR="never")
    p, secs = timed(["cargo", "check", "--locked", "--offline", "-p", args.compile_crate, "-v"], env)
    built = wt.parse_cargo(p.stderr)["compiled"]
    results.update(compile_seconds=secs, compile_units=len(built))
    expect(p.returncode == 0 and args.compile_crate in built,
           f"cold cargo check -p {args.compile_crate} from the registry ({secs}s, compiled {built}) {p.stderr[-800:] if p.returncode else ''}")

    # Still the seed's path after cargo ran (a late automount drive letter would change it).
    reg = wt.cargo_home() / "registry"
    real = os.path.realpath(reg / "src", strict=True)
    expect(wt.norm(real) == wt.norm(reg / "src"), f"realpath({reg / 'src'}) = {real}")

    probe = wt.cargo_home() / "registry" / f".regvolume-write-probe-{os.getpid()}"
    try:
        with open(probe, "wb") as f:
            f.write(b"probe")
            f.flush()
            os.fsync(f.fileno())
        ok = probe.read_bytes() == b"probe"
    except OSError as e:
        ok = False
        log(f"write probe: {e}")
    finally:
        if probe.exists():
            probe.unlink()
    expect(ok, "registry is writable")
    log(f"WARM-REGVOLUME-CHECKS: {json.dumps(results, sort_keys=True)} failures={len(failures)}")
    write_outputs(**results, check_failures=len(failures))
    for f in failures:
        log(f"::error::warm-regvolume checks: {f}")
    return 1 if failures else 0


# ---------------------------------------------------------------- local tests


def cmd_unittest(_: argparse.Namespace) -> int:
    import unittest
    from unittest import mock

    class T(unittest.TestCase):
        def setUp(self):
            self.dir = Path(tempfile.mkdtemp())
            self.addCleanup(shutil.rmtree, self.dir)

        def registry(self, files: dict[str, bytes]) -> Path:
            top = self.dir / "registry"
            for rel, data in files.items():
                p = top / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(data)
            return top

        def test_reg_dirs_follow_warm_target(self):
            self.assertEqual(REG_DIRS, ("cache", "index", "src"))

        def test_scan_lists_files_with_times_and_digests_see_every_change(self):
            top = self.registry({"index/i/.cache/se/rd/serde": b"i", "cache/c/serde-1.crate": b"c",
                                 "src/s/serde-1/.cargo-ok": b'{"v":1}', "src/s/serde-1/build.rs": b"b"})
            os.utime(top / "src/s/serde-1/build.rs", ns=(1_000_000_123_400, 1_000_000_123_400))
            e = scan(top)
            self.assertEqual([r for r, _, _ in e], sorted(["cache/c/serde-1.crate", "index/i/.cache/se/rd/serde",
                                                           "src/s/serde-1/.cargo-ok", "src/s/serde-1/build.rs"]))
            self.assertIn(("src/s/serde-1/build.rs", 1, 1_000_000_123_400), e)
            base = summarize(top, e)
            os.utime(top / "src/s/serde-1/build.rs", ns=(1_000_000_123_500, 1_000_000_123_500))
            self.assertNotEqual(listing_digest(scan(top)), base["listing_sha256"])  # 100 ns matters
            os.utime(top / "src/s/serde-1/build.rs", ns=(1_000_000_123_400, 1_000_000_123_400))
            (top / "src/s/serde-1/build.rs").write_bytes(b"x")  # same size, new bytes
            os.utime(top / "src/s/serde-1/build.rs", ns=(1_000_000_123_400, 1_000_000_123_400))
            again = summarize(top, scan(top))
            self.assertEqual(again["listing_sha256"], base["listing_sha256"])
            self.assertNotEqual(again["content_sha256"], base["content_sha256"])

        def test_scan_rejects_anything_but_registry_dirs_and_regular_files(self):
            top = self.registry({"src/a/lib.rs": b"x"})
            (top / "credentials.toml").write_text("token")
            with self.assertRaisesRegex(Miss, "credentials.toml"):
                scan(top)
            (top / "credentials.toml").unlink()
            (top / "bin").mkdir()
            with self.assertRaisesRegex(Miss, "bin"):
                scan(top)
            (top / "bin").rmdir()
            (top / "System Volume Information").mkdir()
            with self.assertRaises(Miss):
                scan(top)  # only a volume root may hold NTFS's directories
            self.assertEqual(len(scan(top, volume=True)), 1)
            (top / "System Volume Information").rmdir()
            if hasattr(os, "symlink") and not WINDOWS:
                os.symlink("/etc/passwd", top / "src/a/link")
                with self.assertRaisesRegex(Miss, "link"):
                    scan(top)
                (top / "src/a/link").unlink()
            if hasattr(os, "mkfifo"):
                os.mkfifo(top / "src/a/fifo")
                with self.assertRaisesRegex(Miss, "special"):
                    scan(top)

        def seed_case(self) -> tuple[dict, dict]:
            m = {"format": wt.FORMAT, "seed_schema": wt.SEED_SCHEMA, "seed_run": "7", "carrier_sha": "c",
                 "seed_attempt": "1", "sha": "p", "os": "windows", "cargo_home": str(wt.cargo_home())}
            return m, {"id": 7, "head_sha": "c", "run_attempt": 1}

        def test_seed_problems_name_each_identity_break(self):
            m, run = self.seed_case()
            self.assertEqual(seed_problems(m, run, "p"), [])
            for key, bad in (("seed_run", "8"), ("carrier_sha", "x"), ("seed_attempt", "2"), ("sha", "q"),
                             ("os", "linux"), ("cargo_home", "/elsewhere"), ("format", 0), ("seed_schema", 0)):
                with self.subTest(key):
                    self.assertEqual(len(seed_problems({**m, key: bad}, run, "p")), 1)
            self.assertEqual(len(seed_problems(m, run, "")), 1)

        def test_manifest_problems_bind_artifact_to_seed_run_and_tooling(self):
            seed = {"run": 7, "files": 2, "raw_bytes": 9, "part_sha256": "s"}
            man = {"schema": SCHEMA, "seed": dict(seed), "tree": {"files": 2, "bytes": 9},
                   "image": {"zst_file": IMAGE_ZST, "filesystem": "NTFS", "label": LABEL},
                   "producer": {"run_id": "5", "run_attempt": "1", "sha": "h", "tool_digest": tool_digest()}}
            with mock.patch.dict(os.environ, {"GITHUB_RUN_ID": "5", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": "h"}):
                self.assertEqual(manifest_problems(man, seed), [])
                for path, bad in ((("seed", "part_sha256"), "t"), (("producer", "run_id"), "6"),
                                  (("producer", "sha"), "g"), (("producer", "tool_digest"), {}),
                                  (("tree", "files"), 3), (("image", "label"), "x")):
                    with self.subTest(path):
                        bent = json.loads(json.dumps(man))
                        bent[path[0]][path[1]] = bad
                        self.assertEqual(len(manifest_problems(bent, seed)), 1)

        def test_require_members_is_exact(self):
            z = self.dir / "a.zip"
            with zipfile.ZipFile(z, "w") as zf:
                zf.writestr(MANIFEST, "{}")
                zf.writestr(IMAGE_ZST, b"z")
            with zipfile.ZipFile(z) as zf:
                require_members(zf, [IMAGE_ZST, MANIFEST], "a")
                with self.assertRaises(Miss):
                    require_members(zf, [MANIFEST], "a")
            with zipfile.ZipFile(z, "a") as zf:
                zf.writestr("../evil", b"e")
            with zipfile.ZipFile(z) as zf, self.assertRaises(Miss):
                require_members(zf, [IMAGE_ZST, MANIFEST], "a")

        @unittest.skipUnless(shutil.which("zstd"), "zstd")
        def test_unzstd_hashes_both_sides_and_rejects_garbage(self):
            raw = os.urandom(3 << 20) + bytes(5 << 20)
            src = self.dir / "img"
            src.write_bytes(raw)
            subprocess.run(["zstd", "-q", "-3", "-o", str(self.dir / "img.zst"), str(src)], check=True)
            zst = (self.dir / "img.zst").read_bytes()
            with open(self.dir / "img.zst", "rb") as f:
                zin, zout, n = unzstd(f, self.dir / "out")
            self.assertEqual((zin, zout, n), (hashlib.sha256(zst).hexdigest(), hashlib.sha256(raw).hexdigest(), len(raw)))
            self.assertEqual((self.dir / "out").read_bytes(), raw)
            import io
            with self.assertRaises(Miss):
                unzstd(io.BytesIO(b"not zstd" * 1000), self.dir / "bad")

        def test_mount_point_moves_existing_registry_aside_and_back(self):
            reg = self.registry({"src/old/x": b"image tool"})
            with mock.patch.dict(os.environ, {"GITHUB_RUN_ID": "9"}):
                aside = prepare_mount_point(reg)
            self.assertEqual(aside, reg.with_name("registry.pre-regvolume-9"))
            self.assertEqual(list(reg.iterdir()), [])
            self.assertEqual((aside / "src/old/x").read_bytes(), b"image tool")
            undo_mount_point(reg, aside)
            self.assertEqual((reg / "src/old/x").read_bytes(), b"image tool")
            self.assertFalse(aside.exists())
            empty = self.dir / "fresh" / "registry"
            self.assertIsNone(prepare_mount_point(empty))
            self.assertTrue(empty.is_dir())
            if not WINDOWS:
                link = self.dir / "linked"
                os.symlink(empty, link)
                with self.assertRaisesRegex(Miss, "link"):
                    prepare_mount_point(link)

        def test_mount_and_produce_refuse_off_windows(self):
            if WINDOWS:
                self.skipTest("Windows")
            args = argparse.Namespace(require_hit=False)
            with mock.patch.dict(os.environ, {"RUNNER_TEMP": str(self.dir)}), \
                    mock.patch.object(wt, "cargo_home", lambda: self.dir / "home"):
                self.assertEqual(cmd_mount(args), 0)
                args.require_hit = True
                self.assertEqual(cmd_mount(args), 1)
            self.assertFalse((self.dir / "home").exists())

    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if result.wasSuccessful() else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)

    def seed_args(s: argparse.ArgumentParser) -> None:
        s.add_argument("--seed-run", required=True)
        s.add_argument("--seed-sha", required=True)
        s.add_argument("--trusted-branches", required=True,
                       type=lambda v: [b.strip() for b in v.split(",") if b.strip()])
        s.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
        s.add_argument("--api-url", default=os.environ.get("GITHUB_API_URL", "https://api.github.com"))
        s.add_argument("--token", default=os.environ.get("GH_TOKEN", ""))

    s = sub.add_parser("produce", help="Windows: seed cargo-home part -> verified NTFS VHDX image + manifest")
    seed_args(s)
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_produce)
    s = sub.add_parser("mount", help="Windows: verify, attach and mount the image at $CARGO_HOME/registry")
    seed_args(s)
    s.add_argument("--artifact-digest", required=True, help="producer job's upload-artifact digest output")
    s.add_argument("--producer-job", required=True, help="exact name of the producer job in this run")
    s.add_argument("--require-hit", action="store_true", help="exit 1 on a miss (experiment); else exit 0")
    s.set_defaults(fn=cmd_mount)
    s = sub.add_parser("unmount", help="Windows: detach what mount attached")
    s.set_defaults(fn=cmd_unmount)
    s = sub.add_parser("tree", help="listing/content digests of a registry tree")
    s.add_argument("--path", required=True)
    s.add_argument("--volume", action="store_true", help="the path is a volume root (skip NTFS system dirs)")
    s.set_defaults(fn=cmd_tree)
    s = sub.add_parser("checks", help="hosted: cargo on the restored registry (runs cargo)")
    s.add_argument("--root", default=".")
    s.add_argument("--compile-crate", default="serde_json")
    s.set_defaults(fn=cmd_checks)
    s = sub.add_parser("unittest", help="local tests (no mounts, no cargo)")
    s.set_defaults(fn=cmd_unittest)
    args = p.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
