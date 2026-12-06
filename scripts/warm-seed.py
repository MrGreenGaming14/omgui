#!/usr/bin/env python3
"""Seed a warm Cargo target for the warm-CI experiment (branch-only, never published).

The seed compiles a trusted product commit (an ancestor of main) in the same
absolute workspace path and with the same toolchain/env as the candidate lanes,
then packs the compiled `target/ci` units and the complete locked Cargo
registry as independent zstd tar parts for scripts/warm-target.py to restore.

Freshness is not decided here: `warm-target.py stamp` dates every workspace
file T0 and records its hash before anything compiles, so every fingerprint is
newer than every source; on restore, unchanged files get T0 and changed ones
"now", and Cargo's own mtime/fingerprint logic rebuilds exactly what changed.
Stamp layout, T0, kept target directories and the registry parts come from
warm-target.py (same directory) so producer and consumer cannot drift.

Subcommands (run from the repository root of the product checkout):
  gate   --repo R --seed-sha S [--trusted-ref main]   seed must be an ancestor of (or equal to) the trusted ref
  build  [--remote-video]                             cargo fetch --locked + the candidate compile set
  verify-clean                                        sources and toolchain unchanged since stamp (hashes, T0 mtimes)
  pack   --out DIR [--parts N]                        N balanced target parts + cargo-home part, sha256s, manifest, summary

Stdlib only; needs `cargo`, `gh` (gate) and `zstd` on PATH.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tarfile
import time
from pathlib import Path


def _load_warm_target():
    spec = importlib.util.spec_from_file_location("warm_target", Path(__file__).with_name("warm-target.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wt = _load_warm_target()
PROFILE = "ci"
MANIFEST = Path("target") / wt.MANIFEST
TIMINGS = Path("target/warm-seed-timings.json")
SCHEMA = 1
DEFAULT_PARTS = 4
ZSTD_LEVEL = 3

# The candidate lanes' compile set, in production form (profile ci, --locked).
# Every command shares one target dir, so overlapping units are built once.
COMPILE_SET = [
    # direct_lanes: in-place `cargo nextest run --workspace --lib --bins --test '*'`
    # (the union of production's lib and rest archives; same --workspace features).
    ("tests", ["cargo", "test", "--workspace", "--lib", "--bins", "--test", "*", "--no-run"], None),
    # Test shards' OMGUI_SANDBOX_STUB.
    ("stub", ["cargo", "build", "-p", "omgui-sandbox-stub"], None),
    # package lane: scripts/stage-release.sh with OMGUI_RELEASE_PROFILE=ci.
    ("package", ["cargo", "build", "-p", "omgui", "-p", "omgui-sandbox-stub"], None),
    # Linux doctests as production runs them; running them is the only way to build their units.
    ("doctests", ["cargo", "test", "--workspace", "--doc"], "linux"),
]
REMOTE_VIDEO = (
    "remote-video",
    ["cargo", "test", "-p", "omgui-surfaces", "-p", "omgui-ui-surfaces", "-p", "omgui",
     "--features", "omgui/remote-video", "--no-run"],
    "linux",
)


def host_os() -> str:
    return {"linux": "linux", "win32": "windows"}.get(sys.platform, sys.platform)


def log(msg: str) -> None:
    print(msg, flush=True)


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    log("+ " + " ".join(cmd))
    return subprocess.run(cmd, check=True, **kw)


def cargo_home() -> Path:
    return wt.cargo_home().resolve()


def load_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}


def write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


# ---------------------------------------------------------------- gate


def cmd_gate(args: argparse.Namespace) -> None:
    """Fail unless the seed SHA is the trusted ref or one of its ancestors."""
    status = subprocess.run(
        ["gh", "api", f"repos/{args.repo}/compare/{args.trusted_ref}...{args.seed_sha}", "--jq", ".status"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    if status not in ("behind", "identical"):
        sys.exit(f"::error::seed {args.seed_sha} is not on {args.trusted_ref} (compare status: {status or 'none'})")
    head = subprocess.run(["git", "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
    if head != args.seed_sha:
        sys.exit(f"::error::checked-out HEAD {head} is not the seed {args.seed_sha}")
    log(f"seed {args.seed_sha} is trusted: {status} relative to {args.trusted_ref}")


# ---------------------------------------------------------------- build


def cmd_build(args: argparse.Namespace) -> None:
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        sys.exit("::error::RUSTC_WRAPPER is set; seeds are built without sccache")
    if not MANIFEST.exists():
        sys.exit(f"::error::{MANIFEST} missing: run warm-target.py stamp before building")
    osname = host_os()
    steps = [("fetch", ["cargo", "fetch", "--locked"], None)]
    steps += COMPILE_SET + ([REMOTE_VIDEO] if args.remote_video else [])
    timings = load_json(TIMINGS)
    timings.setdefault("steps", [])
    timings.setdefault("disk_free", {})["before_fetch"] = shutil.disk_usage(".").free
    compile_set = []
    for name, cmd, only in steps:
        if only and only != osname:
            continue
        if cmd[1] != "fetch":
            cmd = cmd + ["--profile", PROFILE, "--locked"]
        compile_set.append({"name": name, "cmd": cmd})
        print(f"::group::{name}", flush=True)
        start = time.monotonic()
        run(cmd)
        secs = round(time.monotonic() - start, 2)
        print("::endgroup::", flush=True)
        log(f"{name}: {secs} s")
        timings["steps"].append({"name": name, "seconds": secs})
    timings["compile_set"] = compile_set
    timings["disk_free"]["after_build"] = shutil.disk_usage(".").free
    timings["remote_video"] = bool(args.remote_video and osname == "linux")
    write_json(TIMINGS, timings)


def cmd_verify_clean(_: argparse.Namespace) -> None:
    """The seed is only valid if compiling left the stamped sources and toolchain alone."""
    manifest = load_json(MANIFEST)
    now = {}
    for rel, path in wt.walk(Path.cwd()):
        now[rel] = wt.file_hash(path)
        if rel in manifest["files"] and path.stat().st_mtime != wt.T0:
            sys.exit(f"::error::{rel} was re-dated during the build")
    if now != manifest["files"]:
        added = sorted(set(now) - set(manifest["files"]))
        changed = sorted(k for k in manifest["files"] if now.get(k) != manifest["files"][k])
        sys.exit(f"::error::workspace changed during the build: added {added[:20]} changed/removed {changed[:20]}")
    if wt.toolchain() != manifest["toolchain"]:
        sys.exit("::error::toolchain changed during the build")
    log(f"{len(now)} workspace files unchanged and still dated T0; toolchain unchanged")


# ---------------------------------------------------------------- pack


def tree_files(top: Path, skip_prefix: str = "") -> list[Path]:
    out: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(top):
        dirnames.sort()
        out.extend(Path(dirpath) / n for n in sorted(filenames) if not (skip_prefix and n.startswith(skip_prefix)))
    return out


def target_files(root: Path) -> list[Path]:
    """The profile's build/ (Cargo's build-dir layout: build/<pkg>/<hash>/{fingerprint,out,...},
    as hosted stable Cargo writes it) plus the legacy .fingerprint/deps if present: what
    warm-target keeps. Uplifted outputs, incremental state and auxiliary files are left
    out; cargo recreates them for the units it validates in the consuming job."""
    base = root / "target" / PROFILE
    keep = [base / k for k in sorted(wt.PROFILE_KEEP) if (base / k).is_dir()]
    if not keep:
        sys.exit(f"::error::{base} has none of {sorted(wt.PROFILE_KEEP)}")
    return [f for d in keep for f in tree_files(d)]


def cargo_home_files(home: Path) -> list[Path]:
    return [f for part in wt.CARGO_HOME_PARTS for f in tree_files(home / part, ".package-cache")]


def partition(files: list[Path], count: int) -> list[list[tuple[Path, int]]]:
    """`count` contiguous (path-sorted) slices of roughly equal raw size; never empty."""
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
        sys.exit(f"::error::cannot split {len(sized)} files into {count} non-empty parts")
    return parts


def write_part(dest: Path, files: list[tuple[Path, int]], base: Path, threads: int) -> dict:
    """One self-contained PAX tar (float mtimes, '/' names relative to base) through zstd."""
    start = time.monotonic()
    proc = subprocess.Popen(
        ["zstd", "-q", "-f", f"-{ZSTD_LEVEL}", f"-T{threads}", "-o", str(dest)],
        stdin=subprocess.PIPE,
    )
    try:
        with tarfile.open(fileobj=proc.stdin, mode="w|", format=tarfile.PAX_FORMAT) as tar:
            for f, n in files:
                info = tar.gettarinfo(str(f), arcname=f.relative_to(base).as_posix())
                if info.islnk():
                    # Hard links (Cargo uplifts link into build/) are stored as plain
                    # files: each part must extract alone, and consumers reject links.
                    info.type, info.linkname, info.size = tarfile.REGTYPE, "", n
                if not info.isreg():
                    raise SystemExit(f"::error::{f} is not a regular file; seeds hold regular files only")
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                with open(f, "rb") as fh:
                    tar.addfile(info, fh)
    finally:
        proc.stdin.close()
    if proc.wait() != 0:
        raise RuntimeError(f"zstd failed for {dest}")
    digest = hashlib.sha256()
    with open(dest, "rb") as fh:
        while chunk := fh.read(1 << 22):
            digest.update(chunk)
    return {
        "file": dest.name,
        "bytes": dest.stat().st_size,
        "raw_bytes": sum(n for _, n in files),
        "files": len(files),
        "sha256": digest.hexdigest(),
        "base": "repo" if base == Path.cwd() else "cargo-home",
        "seconds": round(time.monotonic() - start, 2),
    }


def cmd_pack(args: argparse.Namespace) -> None:
    if not shutil.which("zstd"):
        sys.exit("::error::zstd not found on PATH")
    cmd_verify_clean(args)
    root = Path.cwd()
    out = Path(args.out).resolve()
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    home = cargo_home()

    jobs: list[tuple[Path, list[tuple[Path, int]], Path]] = []
    for i, files in enumerate(partition(target_files(root), args.parts)):
        jobs.append((out / f"target-{i:02d}.tar.zst", files, root))
    hfiles = cargo_home_files(home)
    if not hfiles:
        sys.exit(f"::error::no registry under {home}")
    jobs.append((out / "cargo-home.tar.zst", [(f, f.lstat().st_size) for f in hfiles], home))

    start = time.monotonic()
    workers = min(len(jobs), max(1, (os.cpu_count() or 2) // 2))
    threads = max(1, (os.cpu_count() or 2) // workers)
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        parts = list(pool.map(lambda j: write_part(j[0], j[1], j[2], threads), jobs))
    pack_secs = round(time.monotonic() - start, 2)

    manifest = load_json(MANIFEST)
    timings = load_json(TIMINGS)
    manifest.update({
        "seed_schema": SCHEMA,
        # The run's head_sha is the workflow carrier; `sha` (from stamp) is the product.
        "carrier_sha": os.environ.get("GITHUB_SHA", ""),
        "carrier_ref": os.environ.get("GITHUB_REF", ""),
        "seed_run": os.environ.get("GITHUB_RUN_ID", ""),
        "seed_attempt": os.environ.get("GITHUB_RUN_ATTEMPT", ""),
        "seed_workflow_ref": os.environ.get("GITHUB_WORKFLOW_REF", ""),
        "profile": PROFILE,
        "compile_set": timings.get("compile_set", []),
        "remote_video": timings.get("remote_video", False),
        "timings": {"steps": timings.get("steps", []), "pack_seconds": pack_secs},
        "disk_free": {**timings.get("disk_free", {}), "after_pack": shutil.disk_usage(".").free,
                      "after_pack_out": shutil.disk_usage(out).free},
        "seed_parts": parts,
        "kept_dirs": sorted(k for k in wt.PROFILE_KEEP if (root / "target" / PROFILE / k).is_dir()),
        # Consumers miss unless they run the same producer/consumer tooling.
        "tool_digest": {p.name: wt.file_hash(p) for p in (Path(__file__).resolve(), Path(wt.__file__).resolve())},
        "zstd_level": ZSTD_LEVEL,
    })
    write_json(MANIFEST, manifest)
    shutil.copy2(MANIFEST, out / wt.MANIFEST)
    summary(manifest)


def human(n: float) -> str:
    for unit in ("B", "KiB", "MiB", "GiB"):
        if n < 1024 or unit == "GiB":
            return f"{n:.1f} {unit}" if unit != "B" else f"{int(n)} B"
        n /= 1024
    return str(n)


def summary(m: dict) -> None:
    lines = [f"### warm seed ({host_os()}) product {m.get('sha', '')}", "", "| step | seconds |", "|---|---:|"]
    lines += [f"| {s['name']} | {s['seconds']} |" for s in m["timings"]["steps"]]
    lines += [f"| pack | {m['timings']['pack_seconds']} |", "", "| part | files | raw | zstd | seconds |", "|---|---:|---:|---:|---:|"]
    for p in m["seed_parts"]:
        lines.append(f"| {p['file']} | {p['files']} | {human(p['raw_bytes'])} | {human(p['bytes'])} | {p['seconds']} |")
    lines.append(f"| **total** | {sum(p['files'] for p in m['seed_parts'])} | {human(sum(p['raw_bytes'] for p in m['seed_parts']))} "
                 f"| {human(sum(p['bytes'] for p in m['seed_parts']))} | |")
    text = "\n".join(lines) + "\n"
    log(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as fh:
            fh.write(text)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("gate")
    g.add_argument("--repo", required=True)
    g.add_argument("--seed-sha", required=True)
    g.add_argument("--trusted-ref", default="main")
    b = sub.add_parser("build")
    b.add_argument("--remote-video", action="store_true")
    sub.add_parser("verify-clean")
    k = sub.add_parser("pack")
    k.add_argument("--out", required=True)
    k.add_argument("--parts", type=int, default=DEFAULT_PARTS, help="target parts (fixed: one upload step each)")
    a = p.parse_args()
    {"gate": cmd_gate, "build": cmd_build, "verify-clean": cmd_verify_clean, "pack": cmd_pack}[a.cmd](a)


if __name__ == "__main__":
    main()
