#!/usr/bin/env python3
"""Warm Cargo target seed: source stamping for the seed build, verified restore for consumers.

Cargo decides that a path crate is fresh by comparing the mtimes of the source files
recorded in its dep-info against the mtime of the fingerprint's dep-info file; every
other input (rustc -vV, profile, features, flags, dependency graph, Cargo.lock, env!
values, rerun-if-env-changed) is hashed into the fingerprint and rebuilds by itself.
A fresh checkout dates every file "now", which would make every workspace crate dirty,
so the two sides agree on a content-addressed date instead:

* seed side, before the build (`stamp`): every file of the workspace (outside .git and
  target) gets mtime T0, and its SHA-256 (plus the executable bit on POSIX) is recorded
  in the manifest. Everything the build writes is therefore newer than every source.
* consumer side (`restore`): a file whose path, content and mode equal the manifest gets
  T0 again, so the crates that read it stay fresh. Every other file (changed, new,
  renamed, untracked) is dated now, newer than any restored dep-info, so cargo rebuilds
  what reads it. A deleted file is missing from disk, which cargo also treats as dirty.
  This covers out-of-crate include_str!/include_bytes!, build scripts, rerun-if-changed
  and the package-directory scan of build scripts without rerun-if-changed alike.

Restored uplifted outputs (files directly in `target/<profile>/`, examples, nextest
archives, ...) are deleted: cargo re-links them from its build directories for fresh
units too, so any binary at those paths was produced or validated by cargo in the
consuming job.

The seed (scripts/warm-seed.py, .github/workflows/warm-seed.yml) uploads, per OS:
`warm-seed-<os>-manifest` (warm-seed.json, with `seed_parts`), and one artifact per part,
`warm-seed-<os>-<part>` holding `<part>.tar.zst` (`target-NN`, `cargo-home`).

Subcommands: stamp (seed side), restore (consumer, run by the warm-target action),
selftest (hosted cargo freshness evidence), unittest (local, no cargo).
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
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
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

FORMAT = 1
T0 = 946684800  # 2000-01-01T00:00:00Z: older than any build output.
SEED_WORKFLOW = ".github/workflows/warm-seed.yml"
SEED_EVENTS = {"push", "workflow_dispatch"}
MANIFEST = "warm-seed.json"
SKIP_DIRS = {".git", "target"}
# Cargo outputs a profile directory keeps; everything else in target/ is uplifted or
# auxiliary output that cargo (re)creates for the units this job builds.
PROFILE_KEEP = {".fingerprint", "build", "deps"}
TARGET_KEEP = {"CACHEDIR.TAG"}
CARGO_HOME_PARTS = ("registry/index", "registry/cache", "registry/src", "git/db", "git/checkouts")
# Environment that changes compiled output or where it lives; the seed records it and a
# consumer with different values does not restore (cargo would rebuild most of it anyway).
GATED_ENV = (
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
    "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
    "CARGO_PROFILE_CI_INCREMENTAL",
    "CARGO_INCREMENTAL",
)
IMAGE_ENV = ("ImageOS", "ImageVersion", "RUNNER_ARCH")
HEADROOM = 4 << 30  # free disk left for the delta compile after a restore
WINDOWS = os.name == "nt"


class Miss(Exception):
    """The seed cannot be used; the consumer builds from scratch."""


def log(msg: str) -> None:
    print(msg, flush=True)


def run_text(cmd: list[str]) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def toolchain() -> dict[str, str]:
    return {"rustc": run_text(["rustc", "-vV"]).strip(), "cargo": run_text(["cargo", "-V"]).strip()}


def cargo_home() -> Path:
    home = os.environ.get("CARGO_HOME")
    return Path(home) if home else Path.home() / ".cargo"


def norm(p: str | Path) -> str:
    return os.path.normcase(os.path.abspath(str(p)))


def runner_os() -> str:
    names = {"Linux": "linux", "Windows": "windows", "macOS": "macos"}
    return names.get(os.environ.get("RUNNER_OS", ""), "windows" if WINDOWS else sys.platform)


# ---------------------------------------------------------------- workspace tree


def walk(root: Path):
    """Yield (relative posix path, Path) for every regular file outside .git/target."""
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir == ".":
            dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
            rel_dir = ""
        # Restore staging directories are never sources.
        dirnames[:] = [d for d in dirnames if not d.startswith(".warm-")]
        for name in filenames:
            path = Path(dirpath, name)
            if path.is_symlink() or not path.is_file():
                continue
            rel = f"{rel_dir}/{name}" if rel_dir else name
            yield rel.replace(os.sep, "/"), path


def file_hash(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def executable(path: Path) -> bool:
    return not WINDOWS and bool(path.stat().st_mode & stat.S_IXUSR)


def tree(root: Path) -> dict[str, str]:
    return {rel: file_hash(path) for rel, path in walk(root)}


def set_mtime(path: Path, when: float) -> None:
    os.utime(path, (when, when))


# ---------------------------------------------------------------- seed side


def cmd_stamp(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    target = root / "target"
    if target.exists() and any(p.name != MANIFEST for p in target.iterdir()):
        sys.exit("stamp: target/ must be empty before the seed build (no inherited outputs)")
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        sys.exit("stamp: RUSTC_WRAPPER must be unset for a seed build")
    files, modes = {}, {}
    for rel, path in walk(root):
        files[rel] = file_hash(path)
        if executable(path):
            modes[rel] = "x"
        set_mtime(path, T0)
    sha = args.sha or os.environ.get("GITHUB_SHA") or run_text(["git", "-C", str(root), "rev-parse", "HEAD"]).strip()
    manifest = {
        "format": FORMAT,
        "t0": T0,
        "os": runner_os(),
        "sha": sha,
        "toolchain": toolchain(),
        "workspace": str(root),
        "cargo_home": str(cargo_home().resolve()),
        "env": {k: os.environ.get(k, "") for k in GATED_ENV},
        "image": {k: os.environ.get(k, "") for k in IMAGE_ENV},
        "stamped_at": time.time(),
        "files": files,
        "modes": modes,
    }
    out = Path(args.manifest)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(manifest, indent=1, sort_keys=True))
    log(f"stamp: {len(files)} files dated {T0} ({len(modes)} executable); manifest {out}")
    return 0


# ---------------------------------------------------------------- GitHub API


class Api:
    def __init__(self, repo: str, token: str, server: str = "https://api.github.com"):
        self.repo, self.token, self.server = repo, token, server.rstrip("/")

    def request(self, url: str) -> urllib.request.Request:
        req = urllib.request.Request(url)
        req.add_header("Accept", "application/vnd.github+json")
        req.add_header("X-GitHub-Api-Version", "2022-11-28")
        # Unredirected: artifact downloads redirect to blob storage, which rejects (and
        # must not see) the token.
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


def parse_time(s: str) -> float:
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()


def check_run(run: dict, repo: str, branches: set[str]) -> None:
    """Raise Miss unless the run is a successful seed run pushed to a trusted branch here.

    The run's head_sha is the workflow carrier (reviewed seed tooling); the product it
    compiled is the manifest's `sha`, bound to this run by `seed_run`/`carrier_sha`.
    """
    checks = {
        "repository": (run.get("repository") or {}).get("full_name") == repo,
        "head repository (no forks)": (run.get("head_repository") or {}).get("full_name") == repo,
        f"workflow {SEED_WORKFLOW}": (run.get("path") or "").split("@")[0] == SEED_WORKFLOW,
        f"event in {sorted(SEED_EVENTS)}": run.get("event") in SEED_EVENTS,
        f"branch in {sorted(branches)}": run.get("head_branch") in branches,
        "completed successfully": run.get("status") == "completed" and run.get("conclusion") == "success",
    }
    failed = [k for k, ok in checks.items() if not ok]
    if failed:
        raise Miss(f"untrusted seed run {run.get('id')}: {', '.join(failed)}")


def check_manifest(m: dict, run: dict, seed_sha: str, workspace: Path, tc: dict, env: dict[str, str],
                   require_image: bool) -> None:
    def same(a: str, b: str) -> bool:
        return norm(a) == norm(b)

    problems = []
    if m.get("format") != FORMAT:
        problems.append(f"format {m.get('format')}")
    if m.get("t0") != T0:
        problems.append("t0")
    if str(m.get("seed_run")) != str(run.get("id")) or m.get("carrier_sha") != run.get("head_sha"):
        problems.append(f"manifest names run {m.get('seed_run')}@{m.get('carrier_sha')}, not {run.get('id')}@{run.get('head_sha')}")
    if seed_sha and m.get("sha") != seed_sha:
        problems.append(f"product {m.get('sha')} != seed-sha {seed_sha}")
    if m.get("os") != runner_os():
        problems.append(f"os {m.get('os')} != {runner_os()}")
    if m.get("toolchain") != tc:
        problems.append(f"toolchain {m.get('toolchain')} != {tc}")
    if not same(m.get("workspace", ""), str(workspace)):
        problems.append(f"workspace {m.get('workspace')} != {workspace}")
    if not same(m.get("cargo_home", ""), str(cargo_home().resolve())):
        problems.append(f"CARGO_HOME {m.get('cargo_home')} != {cargo_home()}")
    for k in GATED_ENV:
        if m.get("env", {}).get(k, "") != env.get(k, ""):
            problems.append(f"{k} {m.get('env', {}).get(k)!r} != {env.get(k, '')!r}")
    if require_image:
        for k in IMAGE_ENV:
            if m.get("image", {}).get(k, "") != env.get(k, ""):
                problems.append(f"{k} {m.get('image', {}).get(k)!r} != {env.get(k, '')!r}")
    if problems:
        raise Miss("seed does not match this job: " + "; ".join(problems))


def check_ancestry(api: Api, seed: str, head: str) -> str:
    """The product seed must be `head` or one of its ancestors."""
    status = api.get(f"compare/{seed}...{head}").get("status")
    if status not in ("ahead", "identical"):
        raise Miss(f"seed product {seed} is not an ancestor of {head} (compare: {status})")
    return status


def event_base() -> tuple[str, str]:
    """(commit the seed must be an ancestor of, its description)."""
    path = os.environ.get("GITHUB_EVENT_PATH")
    if os.environ.get("GITHUB_EVENT_NAME", "").startswith("pull_request") and path:
        base = json.loads(Path(path).read_text(encoding="utf-8"))["pull_request"]["base"]["sha"]
        return base, "pull request base"
    return os.environ.get("GITHUB_SHA", ""), "checked-out commit"


# ---------------------------------------------------------------- consumer side


def tar_binary() -> str:
    if WINDOWS:
        # System32\tar.exe is bsdtar; Git's GNU tar is what actions/cache uses too.
        git_tar = Path(os.environ.get("ProgramFiles", r"C:\Program Files"), "Git", "usr", "bin", "tar.exe")
        if git_tar.exists():
            return str(git_tar)
    return shutil.which("tar") or "tar"


def extract(src, dest: Path, expect_sha256: str, name: str) -> None:
    """Stream a .tar.zst into dest through zstd | GNU tar, checking its SHA-256 on the way.

    dest is a staging directory: a digest mismatch found at the end discards it whole.
    """
    dest.mkdir(parents=True, exist_ok=True)
    z = subprocess.Popen(["zstd", "-q", "-d", "-c"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    tar = subprocess.Popen([tar_binary(), "-xf", "-"], cwd=dest, stdin=z.stdout)
    z.stdout.close()
    h = hashlib.sha256()
    copied = True
    try:
        while block := src.read(8 << 20):
            h.update(block)
            z.stdin.write(block)
    except BrokenPipeError:
        copied = False  # zstd or tar died; their exit status says why
    finally:
        try:
            z.stdin.close()
        except BrokenPipeError:
            copied = False
        zs, ts = z.wait(), tar.wait()
    if zs or ts or not copied:
        raise Miss(f"extracting {name} failed (zstd {zs}, tar {ts})")
    if h.hexdigest() != expect_sha256:
        raise Miss(f"{name} sha256 {h.hexdigest()} != manifest {expect_sha256}")


def is_profile(entry: Path) -> bool:
    return entry.is_dir() and any((entry / k).is_dir() for k in PROFILE_KEEP)


def prune_target(target: Path) -> int:
    """Keep only cargo's build directories; return the number of entries removed."""
    removed = 0
    for entry in list(target.iterdir()):
        if entry.name in TARGET_KEEP:
            continue
        if is_profile(entry):
            for sub in list(entry.iterdir()):
                if sub.name not in PROFILE_KEEP:
                    rm(sub)
                    removed += 1
        else:
            rm(entry)
            removed += 1
    return removed


def rm(path: Path) -> None:
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


def restamp(root: Path, files: dict[str, str], modes: dict[str, str], now: float) -> tuple[int, list[str]]:
    """Date unchanged files T0 and everything else now; return (unchanged, others)."""
    same, others = 0, []
    for rel, path in walk(root):
        if files.get(rel) == file_hash(path) and (WINDOWS or (rel in modes) == executable(path)):
            set_mtime(path, T0)
            same += 1
        else:
            set_mtime(path, now)
            others.append(rel)
    return same, others


def write_outputs(**values: str) -> None:
    out = os.environ.get("GITHUB_OUTPUT")
    lines = "".join(f"{k}={v}\n" for k, v in values.items())
    if out:
        with open(out, "a", encoding="utf-8") as f:
            f.write(lines)


def gib(n: float) -> str:
    return f"{n / 2**30:.2f} GiB"


def download_manifest(api: Api, art: dict, workdir: Path) -> dict:
    zpath = workdir / "manifest.zip"
    h = hashlib.sha256()
    with api.open(art["archive_download_url"]) as r, open(zpath, "wb") as f:
        while block := r.read(1 << 20):
            h.update(block)
            f.write(block)
    if f"sha256:{h.hexdigest()}" != art.get("digest"):
        raise Miss(f"artifact {art['name']} digest mismatch")
    with zipfile.ZipFile(zpath) as zf:
        if zf.namelist() != [MANIFEST]:
            raise Miss(f"artifact {art['name']} holds {zf.namelist()}, expected [{MANIFEST}]")
        return json.loads(zf.read(MANIFEST))


def restore(args: argparse.Namespace, workdir: Path) -> dict[str, str]:
    root = Path(args.root).resolve()
    if os.environ.get("RUSTC_WRAPPER") or os.environ.get("CARGO_BUILD_RUSTC_WRAPPER"):
        raise SystemExit("warm-target: RUSTC_WRAPPER is set; the seed is built without it")
    if not args.seed_run:
        raise Miss("no seed-run given")
    if not args.seed_run.isdigit():
        raise SystemExit(f"warm-target: seed-run must be a workflow run ID, got {args.seed_run!r}")
    for tool in ("zstd", tar_binary()):
        if not shutil.which(tool):
            raise Miss(f"{tool} not found")
    api = Api(args.repo, args.token, args.api_url)
    run = api.get(f"actions/runs/{args.seed_run}")
    check_run(run, args.repo, set(args.trusted_branches))

    osname = runner_os()
    prefix = f"warm-seed-{osname}-"
    artifacts = [a for a in api.get(f"actions/runs/{run['id']}/artifacts?per_page=100")["artifacts"]
                 if a["name"].startswith(prefix)]
    by_name = {a["name"]: a for a in artifacts}
    if len(by_name) != len(artifacts):
        raise Miss(f"duplicate {prefix}* artifacts")
    for a in artifacts:
        if a.get("expired"):
            raise Miss(f"artifact {a['name']} expired")
        if a["workflow_run"]["id"] != run["id"]:
            raise Miss(f"artifact {a['name']} is not from run {run['id']}")
        if not (a.get("digest") or "").startswith("sha256:"):
            raise Miss(f"artifact {a['name']} has no sha256 digest")
    if prefix + "manifest" not in by_name:
        raise Miss(f"seed run {run['id']} has no {prefix}manifest artifact")

    # Everything cheap is checked before the large parts are downloaded.
    manifest = download_manifest(api, by_name[prefix + "manifest"], workdir)
    check_manifest(manifest, run, args.seed_sha, root, toolchain(), dict(os.environ), args.require_image)
    sha = manifest["sha"]
    base, base_what = event_base()
    relation = check_ancestry(api, sha, base) if base else "unknown"
    parts = manifest.get("seed_parts") or []
    names = {prefix + p["file"].removesuffix(".tar.zst"): p for p in parts}
    if not parts or not all(p["file"].endswith(".tar.zst") and p.get("base") in ("repo", "cargo-home") for p in parts):
        raise Miss("manifest has no usable seed_parts")
    if set(names) != set(by_name) - {prefix + "manifest"}:
        raise Miss(f"artifacts {sorted(by_name)} do not match manifest parts {sorted(names)}")
    if not any(p["base"] == "repo" for p in parts) or not any(p["base"] == "cargo-home" for p in parts):
        raise Miss("seed lacks a target or cargo-home part")
    now = time.time()
    if now <= parse_time(run["updated_at"]):
        raise Miss("runner clock is not after the seed run")

    # Disk: the restored bytes, the zips in flight, and room for the delta compile.
    raw = sum(p["raw_bytes"] for p in parts)
    sizes = sorted((by_name[n]["size_in_bytes"] for n in names), reverse=True)
    free = shutil.disk_usage(root).free
    workers = 0
    for k in range(len(sizes), 0, -1):
        if raw + sum(sizes[:k]) + HEADROOM <= free:
            workers = k
            break
    if not workers:
        raise Miss(f"disk: {gib(free)} free < {gib(raw + sizes[0] + HEADROOM)} needed")
    log(f"warm-target: disk {gib(free)} free, seed {gib(raw)} raw in {len(parts)} parts, {workers} at a time")

    staging = root / ".warm-staging"
    home = cargo_home()
    home_staging = home / ".warm-staging"

    def fetch(name: str) -> float:
        art, part = by_name[name], names[name]
        start = time.monotonic()
        zpath = workdir / f"{name}.zip"
        h = hashlib.sha256()
        with api.open(art["archive_download_url"]) as r, open(zpath, "wb") as f:
            while block := r.read(8 << 20):
                h.update(block)
                f.write(block)
        if f"sha256:{h.hexdigest()}" != art["digest"]:
            raise Miss(f"artifact {name} digest mismatch")
        with zipfile.ZipFile(zpath) as zf:
            if zf.namelist() != [part["file"]]:
                raise Miss(f"artifact {name} holds {zf.namelist()}, expected [{part['file']}]")
            with zf.open(part["file"]) as src:
                extract(src, staging if part["base"] == "repo" else home_staging, part["sha256"], part["file"])
        zpath.unlink()
        return time.monotonic() - start

    t_start = time.monotonic()
    try:
        for d in (staging, home_staging):
            if d.exists():
                shutil.rmtree(d)
        with concurrent.futures.ThreadPoolExecutor(workers) as pool:
            futures = {pool.submit(fetch, n): n for n in sorted(names, key=lambda n: -by_name[n]["size_in_bytes"])}
            errors = []
            for fut in concurrent.futures.as_completed(futures):
                try:
                    log(f"warm-target: {futures[fut]} restored in {fut.result():.1f}s")
                except Miss as e:
                    errors.append(str(e))
                except Exception as e:  # noqa: BLE001 - any failure (ENOSPC, network) is a miss
                    errors.append(f"{futures[fut]}: {type(e).__name__}: {e}")
        if errors:
            raise Miss("; ".join(errors))
        if sorted(os.listdir(staging)) != ["target"]:
            raise Miss(f"target parts hold {sorted(os.listdir(staging))}, expected only target/")
        if not set(os.listdir(home_staging)) <= {"registry", "git"}:
            raise Miss(f"cargo-home part holds {sorted(os.listdir(home_staging))}")
        t_extract = time.monotonic() - t_start

        # Commit: target/ and the cargo home parts move into place.
        target = root / "target"
        if target.exists():
            shutil.rmtree(target)
        os.replace(staging / "target", target)
        pruned = prune_target(target)
        for part in CARGO_HOME_PARTS:
            src = home_staging / part
            if src.exists():
                dst = home / part
                if dst.exists():
                    shutil.rmtree(dst)
                dst.parent.mkdir(parents=True, exist_ok=True)
                os.replace(src, dst)
        same, others = restamp(root, manifest["files"], manifest.get("modes", {}), now)
        present = {rel for rel, _ in walk(root)}
        removed = sorted(set(manifest["files"]) - present)
    finally:
        for d in (staging, home_staging):
            if d.exists():
                shutil.rmtree(d, ignore_errors=True)
    log(f"warm-target: {len(parts)} parts, {gib(sum(sizes))} zstd / {gib(raw)} raw, restored in {t_extract:.1f}s")
    log(f"warm-target: pruned {pruned} uplifted/auxiliary target entries")
    log(f"warm-target: {base_what} {base} vs seed product {sha}: {relation} (seed is its ancestor)")
    log(f"warm-target: {same} files unchanged since seed (dated T0); {len(others)} changed/new dated now; "
        f"{len(removed)} removed")
    for rel in others:
        log(f"  changed/new: {rel}")
    for rel in removed:
        log(f"  removed: {rel}")
    log(f"warm-target: disk {gib(shutil.disk_usage(root).free)} free after restore")
    return {"hit": "true", "reason": "restored", "seed-sha": sha, "changed": str(len(others)),
            "removed": str(len(removed)), "seconds": f"{t_extract:.1f}"}


def cleanup_miss(root: Path) -> None:
    """A miss must leave no restored state behind: no target/, no partial registry."""
    for d in (root / ".warm-staging", cargo_home() / ".warm-staging", root / "target"):
        if d.exists():
            shutil.rmtree(d, ignore_errors=True)


def cmd_restore(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    tmp = tempfile.mkdtemp(prefix="warm-target-", dir=os.environ.get("RUNNER_TEMP"))
    try:
        out = restore(args, Path(tmp))
        log(f"WARM-TARGET: hit reason=restored seed-run={args.seed_run} seed-sha={out['seed-sha']} "
            f"changed={out['changed']} removed={out['removed']} seconds={out['seconds']}")
    except Miss as e:
        cleanup_miss(root)
        reason = " ".join(str(e).split())
        log(f"::warning::warm-target miss: {reason}")
        log(f"WARM-TARGET: miss reason={reason} seed-run={args.seed_run} seed-sha={args.seed_sha}")
        out = {"hit": "false", "reason": reason, "seed-sha": "", "changed": "", "removed": "", "seconds": ""}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    write_outputs(**out)
    return 0


# ---------------------------------------------------------------- hosted evidence


def cmd_selftest(args: argparse.Namespace) -> int:
    """Run cargo -v and classify units; assert expectations (hosted runners only)."""
    env = dict(os.environ, CARGO_TERM_COLOR="never")
    proc = subprocess.run(["cargo", *args.cargo, "-v"], env=env, capture_output=True, text=True)
    sys.stdout.write(proc.stdout)
    fresh, built, dirty = set(), set(), {}
    for line in proc.stderr.splitlines():
        s = line.strip()
        for word, bucket in (("Fresh ", fresh), ("Compiling ", built)):
            if s.startswith(word):
                bucket.add(s[len(word):].split(" ")[0])
        if s.startswith("Dirty "):
            name, _, why = s[len("Dirty "):].partition(": ")
            dirty[name.split(" ")[0]] = why
        if not s.startswith(("Running ", "Fresh ")):
            print(line)
    report = {"status": proc.returncode, "fresh": sorted(fresh), "compiled": sorted(built), "dirty": dirty}
    print(json.dumps(report, indent=1))
    if args.json:
        Path(args.json).write_text(json.dumps(report, indent=1))
    failures = [f"expected rebuild of {c}" for c in args.expect_compiled if c not in built]
    failures += [f"unexpected rebuild of {c}" for c in args.expect_fresh if c in built]
    if args.expect_failure:
        failures += ["build succeeded although a dep-info source was deleted"] if proc.returncode == 0 else []
    elif proc.returncode:
        failures.append(f"cargo exited {proc.returncode}")
    for f in failures:
        print(f"::error::selftest: {f}")
    return 1 if failures else 0


# ---------------------------------------------------------------- local tests


def cmd_unittest(_: argparse.Namespace) -> int:
    import unittest

    class T(unittest.TestCase):
        def setUp(self):
            self.dir = Path(tempfile.mkdtemp())
            self.addCleanup(shutil.rmtree, self.dir)

        def ws(self, files: dict[str, str]) -> Path:
            for rel, text in files.items():
                p = self.dir / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(text)
            return self.dir

        def test_restamp_dates_only_identical_paths_t0(self):
            root = self.ws({"a/lib.rs": "1", "a/b.rs": "2", "icons/x.svg": "s", "build.rs": "b", "gone.rs": "g",
                            "run.sh": "x"})
            seed = tree(root)
            (root / "a/lib.rs").write_text("changed")
            os.rename(root / "a/b.rs", root / "a/c.rs")  # rename, same content
            (root / "icons/x.svg").write_text("s2")  # out-of-crate include
            (root / "gone.rs").unlink()
            (root / "new.rs").write_text("n")
            os.chmod(root / "run.sh", 0o755)  # mode-only change
            (root / "target").mkdir()
            (root / "target/ignored").write_text("t")
            (root / ".git").mkdir()
            (root / ".git/HEAD").write_text("h")
            now = time.time()
            same, others = restamp(root, seed, {}, now)
            expect = ["a/c.rs", "a/lib.rs", "icons/x.svg", "new.rs"] + ([] if WINDOWS else ["run.sh"])
            self.assertEqual(sorted(others), sorted(expect))
            self.assertEqual(same, 6 - len(expect))  # build.rs (+ run.sh on Windows)
            self.assertEqual((root / "build.rs").stat().st_mtime, T0)
            for rel in others:
                self.assertEqual((root / rel).stat().st_mtime, now)
            self.assertNotEqual((root / "target/ignored").stat().st_mtime, T0)

        def test_restamp_redates_unchanged_content_after_checkout(self):
            root = self.ws({"x.rs": "same"})
            seed = tree(root)
            set_mtime(root / "x.rs", time.time() + 100)  # checkout dated it now
            self.assertEqual(restamp(root, seed, {}, time.time()), (1, []))
            self.assertEqual((root / "x.rs").stat().st_mtime, T0)

        def test_prune_keeps_only_cargo_build_dirs(self):
            t = self.dir / "target"
            for rel in ("ci/.fingerprint/a/x", "ci/deps/a-1", "ci/build/b/out", "ci/omgui", "ci/examples/e",
                        "ci/incremental/i", "ci/.cargo-lock", "ci/omgui.d", "nextest/rest.tar.zst",
                        "release/omgui", "warm-seed.json", "CACHEDIR.TAG"):
                (t / rel).parent.mkdir(parents=True, exist_ok=True)
                (t / rel).write_text("x")
            prune_target(t)
            left = sorted(str(p.relative_to(t)).replace(os.sep, "/") for p in t.rglob("*") if p.is_file())
            self.assertEqual(left, ["CACHEDIR.TAG", "ci/.fingerprint/a/x", "ci/build/b/out", "ci/deps/a-1"])

        def test_run_trust(self):
            repo = "o/r"
            good = {"id": 1, "repository": {"full_name": repo}, "head_repository": {"full_name": repo},
                    "path": SEED_WORKFLOW, "event": "push", "head_branch": "ci/warm-track-lab",
                    "status": "completed", "conclusion": "success", "head_sha": "carrier"}
            check_run(good, repo, {"ci/warm-track-lab"})
            bad = {
                "fork": {"head_repository": {"full_name": "evil/r"}},
                "pr": {"event": "pull_request"},
                "workflow": {"path": ".github/workflows/ci.yml"},
                "branch": {"head_branch": "feature"},
                "failed": {"conclusion": "failure"},
                "running": {"status": "in_progress", "conclusion": None},
                "repo": {"repository": {"full_name": "evil/r"}},
            }
            for name, patch in bad.items():
                with self.subTest(name), self.assertRaises(Miss):
                    check_run({**good, **patch}, repo, {"ci/warm-track-lab"})

        def test_manifest_gate(self):
            tc = {"rustc": "rustc 1.91.0 (abc)", "cargo": "cargo 1.91.0"}
            run = {"id": 5, "head_sha": "carrier"}
            env = {"ImageOS": "ubuntu24", "ImageVersion": "20261129.29", "RUNNER_ARCH": "X64"}
            m = {"format": FORMAT, "t0": T0, "os": runner_os(), "toolchain": tc, "workspace": str(self.dir),
                 "cargo_home": str(cargo_home().resolve()), "env": {k: "" for k in GATED_ENV}, "image": env,
                 "sha": "product", "seed_run": "5", "carrier_sha": "carrier"}
            check_manifest(m, run, "product", self.dir, tc, env, True)
            check_manifest(m, run, "", self.dir, tc, env, True)
            check_manifest(m, run, "product", self.dir, tc, {**env, "ImageVersion": "x"}, False)
            cases = {
                "toolchain": ({}, {"rustc": "rustc 1.92.0", "cargo": tc["cargo"]}, env),
                "workspace": ({"workspace": "/elsewhere"}, tc, env),
                "rustflags": ({}, tc, {**env, "RUSTFLAGS": "-Ctarget-cpu=native"}),
                "linker": ({"env": {**m["env"], "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER": "lld"}}, tc, env),
                "os": ({"os": "plan9"}, tc, env),
                "format": ({"format": 0}, tc, env),
                "image": ({}, tc, {**env, "ImageVersion": "20261206.1"}),
                "product": ({"sha": "other"}, tc, env),
                "other run": ({"seed_run": "6"}, tc, env),
                "other carrier": ({"carrier_sha": "x"}, tc, env),
            }
            for name, (patch, tc2, env2) in cases.items():
                with self.subTest(name), self.assertRaises(Miss):
                    check_manifest({**m, **patch}, run, "product", self.dir, tc2, env2, True)

        def test_corrupt_archive_is_a_miss(self):
            import io

            with self.assertRaises(Miss):
                extract(io.BytesIO(b"not zstd"), self.dir / "dest", "0" * 64, "x.tar.zst")

        @unittest.skipUnless(shutil.which("zstd") and Path(__file__).with_name("warm-seed.py").exists(), "zstd")
        def test_restore_end_to_end_against_fake_api(self):
            """Producer (warm-seed.py's real part writer) → fake GitHub API → restore."""
            import http.server
            from unittest import mock

            me = sys.modules[__name__]
            sys.modules.setdefault("warm_target", me)
            spec = importlib.util.spec_from_file_location("warm_seed_t", Path(__file__).with_name("warm-seed.py"))
            seedmod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(seedmod)

            tc = {"rustc": "rustc 1.0.0 (fake)", "cargo": "cargo 1.0.0"}
            home = self.dir / "cargo"
            for rel in ("registry/index/i", "registry/cache/c.crate", "registry/src/c/.cargo-ok", "bin/cargo"):
                (home / rel).parent.mkdir(parents=True, exist_ok=True)
                (home / rel).write_text(rel)
            ws = self.dir / "ws"
            for rel in ("crates/a/src/lib.rs", "crates/a/build.rs", "crates/b/src/lib.rs", "icons/x.svg", "gone.rs"):
                (ws / rel).parent.mkdir(parents=True, exist_ok=True)
                (ws / rel).write_text(rel)
            env = {"CARGO_HOME": str(home), "RUNNER_OS": "", **{k: "" for k in GATED_ENV}, "RUSTC_WRAPPER": "",
                   "ImageOS": "img", "ImageVersion": "1", "RUNNER_ARCH": "X64", "GITHUB_EVENT_NAME": "push",
                   "GITHUB_SHA": "merge"}
            patches = [mock.patch.object(me, "toolchain", lambda: tc), mock.patch.dict(os.environ, env)]
            for p in patches:
                p.start()
                self.addCleanup(p.stop)
            manifest_path = self.dir / "m" / MANIFEST
            cmd_stamp(argparse.Namespace(root=str(ws), sha="product", manifest=str(manifest_path)))
            built = time.time() - 60
            for rel in ("ci/.fingerprint/a/dep-lib-a", "ci/deps/liba.rlib", "ci/deps/app-1", "ci/build/a/out/x",
                        "ci/app", "ci/examples/e", "ci/incremental/i", "nextest/rest.tar.zst", "CACHEDIR.TAG"):
                p = ws / "target" / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(rel)
                set_mtime(p, built)
            files = sorted(f for f in (ws / "target").rglob("*") if f.is_file() and "/ci/" in f.as_posix()
                           and f.relative_to(ws / "target/ci").parts[0] in PROFILE_KEEP)
            out = self.dir / "out"
            out.mkdir()
            cwd = os.getcwd()
            os.chdir(ws)  # write_part records base "repo" for the cwd
            try:
                parts = [seedmod.write_part(out / "target-00.tar.zst", [(f, f.stat().st_size) for f in files], ws, 1)]
            finally:
                os.chdir(cwd)
            hfiles = [f for f in home.rglob("*") if f.is_file() and not f.relative_to(home).parts[0] == "bin"]
            parts.append(seedmod.write_part(out / "cargo-home.tar.zst", [(f, f.stat().st_size) for f in hfiles], home, 1))
            manifest = json.loads(manifest_path.read_text())
            manifest.update({"seed_run": "7", "carrier_sha": "carrier", "seed_parts": parts})
            blobs = {}
            for name, member, data in [("manifest", MANIFEST, json.dumps(manifest).encode())] + [
                    (p["file"].removesuffix(".tar.zst"), p["file"], (out / p["file"]).read_bytes()) for p in parts]:
                zpath = self.dir / f"{name}.zip"
                with zipfile.ZipFile(zpath, "w") as zf:
                    zf.writestr(member, data)
                blobs[f"warm-seed-linux-{name}"] = zpath.read_bytes()

            # A fresh consumer: no target, no registry, checkout dates everything now,
            # and the product changed since the seed.
            shutil.rmtree(ws / "target")
            shutil.rmtree(home / "registry")
            (ws / "crates/b/src/lib.rs").write_text("changed")
            os.rename(ws / "icons/x.svg", ws / "icons/y.svg")
            (ws / "gone.rs").unlink()
            for _, p in walk(ws):
                set_mtime(p, time.time())

            state = {"run": {"id": 7, "repository": {"full_name": "o/r"}, "head_repository": {"full_name": "o/r"},
                             "path": SEED_WORKFLOW, "event": "push", "head_branch": "ci/warm-track-lab",
                             "status": "completed", "conclusion": "success", "head_sha": "carrier",
                             "updated_at": "2020-01-01T00:00:00Z"},
                     "serve": dict(blobs), "compare": "ahead", "leaked": [], "compared": []}

            class H(http.server.BaseHTTPRequestHandler):
                def log_message(self, *a):
                    pass

                def send(self, body: bytes, code: int = 200, headers: dict | None = None):
                    self.send_response(code)
                    for k, v in (headers or {}).items():
                        self.send_header(k, v)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

                def do_GET(self):
                    base = f"http://127.0.0.1:{self.server.server_port}"
                    if self.path.startswith("/blob/"):
                        if self.headers.get("Authorization"):
                            state["leaked"].append(self.path)
                        return self.send(state["serve"][self.path[len("/blob/"):]])
                    if self.headers.get("Authorization") != "Bearer tok":
                        return self.send(b"{}", 401)
                    if self.path.startswith("/dl/"):
                        return self.send(b"", 302, {"Location": f"{base}/blob/{self.path[len('/dl/'):]}"})
                    if self.path == "/repos/o/r/actions/runs/7":
                        return self.send(json.dumps(state["run"]).encode())
                    if self.path.startswith("/repos/o/r/compare/"):
                        state["compared"].append(self.path)
                        return self.send(json.dumps({"status": state["compare"]}).encode())
                    if self.path.startswith("/repos/o/r/actions/runs/7/artifacts"):
                        arts = [{"name": n, "expired": False, "size_in_bytes": len(b),
                                 "digest": "sha256:" + hashlib.sha256(b).hexdigest(),
                                 "archive_download_url": f"{base}/dl/{n}", "workflow_run": {"id": 7}}
                                for n, b in blobs.items()]
                        return self.send(json.dumps({"artifacts": arts}).encode())
                    self.send(b"{}", 404)

            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.shutdown)
            args = argparse.Namespace(root=str(ws), seed_run="7", seed_sha="product",
                                      trusted_branches=["ci/warm-track-lab"], require_image=True,
                                      repo="o/r", token="tok", api_url=f"http://127.0.0.1:{server.server_port}")
            work = self.dir / "work"
            work.mkdir()

            def assert_clean_miss(why: str):
                with self.subTest(why), self.assertRaises(Miss):
                    restore(args, work)
                cleanup_miss(ws)
                self.assertFalse((ws / "target").exists())
                self.assertFalse((ws / ".warm-staging").exists())
                self.assertFalse((home / ".warm-staging").exists())
                self.assertFalse((home / "registry").exists())

            tampered = bytearray(blobs["warm-seed-linux-target-00"])
            tampered[-30] ^= 1
            state["serve"]["warm-seed-linux-target-00"] = bytes(tampered)
            assert_clean_miss("artifact tampered in storage")
            state["serve"] = dict(blobs)
            state["run"]["head_branch"] = "pr-branch"
            assert_clean_miss("untrusted branch")
            state["run"]["head_branch"] = "ci/warm-track-lab"
            with mock.patch.object(me, "toolchain", lambda: {**tc, "rustc": "rustc 1.0.1"}):
                assert_clean_miss("toolchain")
            with mock.patch.dict(os.environ, {"ImageVersion": "2"}):
                assert_clean_miss("runner image")
            state["compare"] = "diverged"
            assert_clean_miss("seed not an ancestor")
            state["compare"] = "ahead"
            args.seed_sha = "other-product"
            assert_clean_miss("wrong product")
            args.seed_sha = "product"
            with mock.patch.object(me, "HEADROOM", 1 << 60):
                assert_clean_miss("disk")

            out = restore(args, work)
            self.assertEqual(out["hit"], "true")
            self.assertEqual(state["leaked"], [])
            self.assertEqual(state["compared"][-1], "/repos/o/r/compare/product...merge")
            got = sorted(str(p.relative_to(ws / "target")).replace(os.sep, "/")
                         for p in (ws / "target").rglob("*") if p.is_file())
            self.assertEqual(got, ["ci/.fingerprint/a/dep-lib-a", "ci/build/a/out/x", "ci/deps/app-1",
                                   "ci/deps/liba.rlib"])
            self.assertEqual((ws / "target/ci/deps/liba.rlib").stat().st_mtime, built)  # pax keeps sub-second
            self.assertEqual((home / "registry/src/c/.cargo-ok").read_text(), "registry/src/c/.cargo-ok")
            self.assertTrue((home / "bin/cargo").exists())
            self.assertEqual((ws / "crates/a/src/lib.rs").stat().st_mtime, T0)
            self.assertEqual((ws / "crates/a/build.rs").stat().st_mtime, T0)
            for rel in ("crates/b/src/lib.rs", "icons/y.svg"):
                self.assertGreater((ws / rel).stat().st_mtime, built)
            self.assertEqual((out["changed"], out["removed"]), ("2", "2"))  # x.svg and gone.rs

    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if result.wasSuccessful() else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("stamp", help="seed: date every workspace file T0 and write the manifest")
    s.add_argument("--root", default=".")
    s.add_argument("--sha", default="", help="seed product SHA (default GITHUB_SHA)")
    s.add_argument("--manifest", required=True)
    s.set_defaults(fn=cmd_stamp)
    s = sub.add_parser("restore", help="consumer: verified restore; writes hit/reason outputs")
    s.add_argument("--root", default=".")
    s.add_argument("--seed-run", default="")
    s.add_argument("--seed-sha", default="")
    s.add_argument("--trusted-branches", type=lambda v: [b.strip() for b in v.split(",") if b.strip()], required=True)
    s.add_argument("--require-image", choices=("true", "false"), default="true")
    s.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    s.add_argument("--api-url", default=os.environ.get("GITHUB_API_URL", "https://api.github.com"))
    s.add_argument("--token", default=os.environ.get("GH_TOKEN", ""))
    s.set_defaults(fn=cmd_restore)
    s = sub.add_parser("selftest", help="hosted: run cargo -v, report fresh/compiled/dirty units, assert")
    s.add_argument("--expect-compiled", action="append", default=[])
    s.add_argument("--expect-fresh", action="append", default=[])
    s.add_argument("--expect-failure", action="store_true")
    s.add_argument("--json", default="")
    s.add_argument("cargo", nargs=argparse.REMAINDER, help="cargo arguments after --")
    s.set_defaults(fn=cmd_selftest)
    s = sub.add_parser("unittest", help="local tests of stamp/gate/prune/restore logic (no cargo)")
    s.set_defaults(fn=cmd_unittest)
    args = p.parse_args()
    if getattr(args, "require_image", None) is not None:
        args.require_image = args.require_image == "true"
    if getattr(args, "cargo", None) and args.cargo[0] == "--":
        args.cargo = args.cargo[1:]
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
