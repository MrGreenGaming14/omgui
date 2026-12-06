#!/usr/bin/env python3
"""Sparse Cargo registry index seed (warm-candidate experiment only).

The production PR cache readers (rust-cache, sccache, both read-only) stay
exactly as they are; this adds only the crates.io sparse index cache files
(`registry/index/<dir>/{config.json,.cache/**}`) that the trusted fixed parent
product needs, produced natively per OS by `cargo fetch --locked`.

Why: with a Cargo.lock and every needed index file cached, Cargo answers each
locked query from disk without network. One missing index file makes it fall
back to an index update, revalidating every file over HTTP. rust-cache trims
the index per package name, so a restore can be incomplete even when every
`.crate` archive is present.

Never shipped: `.crate` archives (registry/cache), extracted sources
(registry/src), git sources, the global cache tracker (`.global-cache`, Cargo's
LRU database), `.package-cache` locks, config or credentials. Nothing here
disables Cargo.lock checking: every command is `--locked`, and the `.crate`
checksums of Cargo.lock still verify every downloaded archive.

  seed      producer (warm-sparse-seed.yml): fresh CARGO_HOME, `cargo fetch
            --locked` in the product checkout, prove the index complete for
            every Cargo.lock entry and offline-resolvable, then pack it
  restore   consumer (warm-target action, after rust-cache): verify the seed
            run and artifact, extract it safely over the restored home, then
            identify index and `.crate` misses and fetch them online BEFORE
            any compilation; fail fast if Cargo still cannot resolve offline
  coverage  consumer, after tests: rerun the lane's exact cargo selector
            `--offline --message-format json` (every unit fresh: no compile)
            and account each compiled registry package-target for where its
            index entry and `.crate` came from

Usage:
  warm-sparse.py seed --product DIR --out DIR
  warm-sparse.py restore            (env GH_TOKEN SEED_RUN SEED_SHA)
  warm-sparse.py coverage {tests LANE|package}
"""

import argparse
import hashlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import time
import zipfile

WINDOWS = os.name == "nt"
OS = "windows" if WINDOWS else "linux"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
PRODUCER_PATH = ".github/workflows/warm-sparse-seed.yml"
PRODUCER_BRANCH = "ci/warm-sparse-lab"
ARTIFACT = f"warm-sparse-index-{OS}"
TARBALL = "index.tar.gz"
MANIFEST = "warm-sparse.json"
INDEX_DIR = re.compile(r"^index\.crates\.io-[0-9a-f]{16}$")
# Index cache entries are lowercase crate names under the sparse prefix layout.
ENTRY = re.compile(r"^[a-z0-9_-]+$")
MAX_MEMBER = 64 << 20
MAX_TOTAL = 1 << 30
STATE = os.path.join(os.environ.get("RUNNER_TEMP", "."), "warm-sparse")


def log(msg):
    print(f"WARM-SPARSE: {msg}", flush=True)


def cargo_home():
    return os.environ.get("CARGO_HOME") or os.path.join(os.path.expanduser("~"), ".cargo")


def timed(cmd, cwd=None, env=None, capture=True):
    print("+ " + " ".join(cmd), flush=True)
    started = time.monotonic()
    proc = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE if capture else None,
                          stderr=subprocess.PIPE, text=True, errors="replace")
    seconds = round(time.monotonic() - started, 3)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
        sys.stderr.flush()
    return proc, seconds


def host_triple():
    out = subprocess.run(["rustc", "-vV"], stdout=subprocess.PIPE, text=True, check=True).stdout
    return re.search(r"^host: (\S+)$", out, re.M).group(1)


def tool_versions():
    return {
        "cargo": subprocess.run(["cargo", "-V"], stdout=subprocess.PIPE, text=True, check=True).stdout.strip(),
        "rustc": subprocess.run(["rustc", "-V"], stdout=subprocess.PIPE, text=True, check=True).stdout.strip(),
    }


def lock_packages(path):
    """(name, version) of every crates.io package in Cargo.lock; anything else is refused."""
    packages, current = [], None
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line == "[[package]]":
                current = {}
                packages.append(current)
            elif current is not None and " = " in line and not line.startswith("["):
                key, _, value = line.partition(" = ")
                if key in ("name", "version", "source") and value.startswith('"'):
                    current[key] = value.strip('"')
    registry = []
    for p in packages:
        source = p.get("source")
        if source is None:
            continue  # workspace member
        if source != CRATES_IO:
            raise SystemExit(f"Cargo.lock source {source!r} for {p['name']}: only crates.io is seeded")
        registry.append((p["name"], p["version"]))
    return registry


def index_relpath(name):
    """Sparse index cache layout (Cargo's `make_dep_path`), relative to `.cache`."""
    name = name.lower()
    if len(name) == 1:
        return f"1/{name}"
    if len(name) == 2:
        return f"2/{name}"
    if len(name) == 3:
        return f"3/{name[0]}/{name}"
    return f"{name[0:2]}/{name[2:4]}/{name}"


def index_misses(index_dir, packages):
    """Lock entries whose version is absent from the index cache file (or the file itself)."""
    misses, contents = [], {}
    for name, version in packages:
        rel = index_relpath(name)
        if rel not in contents:
            try:
                with open(os.path.join(index_dir, ".cache", *rel.split("/")), "rb") as f:
                    contents[rel] = f.read()
            except FileNotFoundError:
                contents[rel] = None
        data = contents[rel]
        # Cache records are `version\0json\0`; the header ends with `\0` too.
        if data is None or b"\0" + version.encode() + b"\0" not in data:
            misses.append(f"{name}@{version}")
    return misses


def registry_dirs(home, kind):
    root = os.path.join(home, "registry", kind)
    if not os.path.isdir(root):
        return []
    return sorted(d for d in os.listdir(root) if INDEX_DIR.match(d))


def crate_files(home, index_name):
    d = os.path.join(home, "registry", "cache", index_name)
    return sorted(f for f in os.listdir(d) if f.endswith(".crate")) if os.path.isdir(d) else []


def git_blob(product, path):
    return subprocess.run(["git", "-C", product, "rev-parse", f"HEAD:{path}"],
                          stdout=subprocess.PIPE, text=True, check=True).stdout.strip()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def offline_probe(cwd, env=None):
    """Offline, locked, all-features resolution for the host: Cargo's startup cost
    with the registry as it stands, and the host package set every lane draws from."""
    cmd = ["cargo", "metadata", "--locked", "--offline", "--all-features", "--format-version", "1",
           "--filter-platform", host_triple()]
    proc, seconds = timed(cmd, cwd=cwd, env=env)
    result = {"ok": proc.returncode == 0, "seconds": seconds}
    if proc.returncode:
        lines = [l for l in proc.stderr.splitlines() if l.strip()]
        result["error"] = lines[:6]
        return result, None
    meta = json.loads(proc.stdout)
    by_id = {p["id"]: p for p in meta["packages"]}
    host = sorted({(by_id[n["id"]]["name"], by_id[n["id"]]["version"]) for n in meta["resolve"]["nodes"]
                   if (by_id[n["id"]].get("source") or "") == CRATES_IO})
    result["host_registry_packages"] = len(host)
    # The directory Cargo actually uses (its name hashes the source id and may
    # change across Cargo versions): registry/src/<dir>/<name>-<version>/Cargo.toml
    dirs = {os.path.basename(os.path.dirname(os.path.dirname(p["manifest_path"])))
            for p in meta["packages"] if p.get("source") == CRATES_IO}
    result["index_dir"] = dirs.pop() if len(dirs) == 1 else None
    return result, host


# ---------------------------------------------------------------- producer


def seed(args):
    product = os.path.abspath(args.product)
    out = os.path.abspath(args.out)
    home = os.path.join(out, "cargo-home")
    if os.path.exists(out):
        raise SystemExit(f"{out} already exists; the seed needs a fresh CARGO_HOME")
    os.makedirs(home)
    os.makedirs(os.path.join(out, "artifact"))
    env = dict(os.environ, CARGO_HOME=home)
    for var in ("CARGO_REGISTRIES_CRATES_IO_PROTOCOL", "CARGO_NET_OFFLINE", "RUSTC_WRAPPER"):
        env.pop(var, None)
    if os.path.exists(os.path.join(product, ".cargo")):
        raise SystemExit("product has a .cargo directory: config could change the registry; refusing")

    lock = os.path.join(product, "Cargo.lock")
    packages = lock_packages(lock)
    # cargo fetch without --target: every platform's packages, so the index
    # holds every Cargo.lock entry the resolver can load on either OS.
    proc, fetch_seconds = timed(["cargo", "fetch", "--locked"], cwd=product, env=env, capture=False)
    if proc.returncode:
        raise SystemExit(f"cargo fetch --locked exited {proc.returncode}")

    names = registry_dirs(home, "index")
    entries = os.listdir(os.path.join(home, "registry", "index"))
    if len(names) != 1 or sorted(entries) != names:
        raise SystemExit(f"expected exactly one crates.io sparse index dir, found {entries}")
    index_name = names[0]
    index_dir = os.path.join(home, "registry", "index", index_name)
    misses = index_misses(index_dir, packages)
    if misses:
        raise SystemExit(f"fresh fetch left {len(misses)} Cargo.lock entries out of the index: {misses[:10]}")
    probe, host = offline_probe(product, env)
    if not probe["ok"]:
        raise SystemExit(f"offline resolution failed on the fresh seed: {probe['error']}")

    members = []
    for root, dirs, files in os.walk(index_dir, followlinks=False):
        dirs.sort()
        for d in dirs:
            if os.path.islink(os.path.join(root, d)):
                raise SystemExit(f"symlink in index: {os.path.join(root, d)}")
        for f in sorted(files):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, os.path.join(home, "registry", "index")).replace(os.sep, "/")
            if os.path.islink(full) or not os.path.isfile(full):
                raise SystemExit(f"not a regular file: {full}")
            parts = rel.split("/")
            if not (parts[1:] == ["config.json"]
                    or (len(parts) >= 4 and parts[1] == ".cache" and all(ENTRY.match(p) for p in parts[2:]))):
                raise SystemExit(f"unexpected index member {rel}")
            members.append((rel, full))
    tar_path = os.path.join(out, "artifact", TARBALL)
    raw = 0
    with tarfile.open(tar_path, "w:gz", format=tarfile.PAX_FORMAT, compresslevel=6) as tar:
        for rel, full in members:
            info = tarfile.TarInfo(rel)
            info.size = os.path.getsize(full)
            info.mode, info.uid, info.gid, info.uname, info.gname = 0o644, 0, 0, "", ""
            info.mtime = int(os.path.getmtime(full))
            raw += info.size
            with open(full, "rb") as f:
                tar.addfile(info, f)
    with open(tar_path, "rb") as f:
        tar_bytes = f.read()

    manifest = {
        "schema": 1,
        "os": OS,
        "sha": git_blob_commit(product),
        "lock_blob": git_blob(product, "Cargo.lock"),
        "lock_registry_packages": len(packages),
        "host_registry_packages": len(host),
        "index_dir": index_name,
        "index_files": len(members),
        "index_raw_bytes": raw,
        "tar": TARBALL,
        "tar_bytes": len(tar_bytes),
        "tar_sha256": sha256(tar_bytes),
        "tools": tool_versions(),
        "timings": {"cargo_fetch_cold": fetch_seconds, "offline_probe": probe["seconds"]},
        "seed_run": os.environ.get("GITHUB_RUN_ID"),
        "seed_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
        "seed_workflow_ref": os.environ.get("GITHUB_WORKFLOW_REF"),
        "carrier_sha": os.environ.get("GITHUB_SHA"),
        "carrier_ref": os.environ.get("GITHUB_REF"),
        "excluded": ["registry/cache (.crate)", "registry/src", "git", ".global-cache", ".package-cache",
                     "config", "credentials"],
    }
    with open(os.path.join(out, "artifact", MANIFEST), "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2, sort_keys=True)
    log(json.dumps(manifest, sort_keys=True))
    summary([
        f"### Sparse index seed ({OS})",
        f"product `{manifest['sha']}`, Cargo.lock blob `{manifest['lock_blob']}`, {manifest['tools']['cargo']}",
        f"{len(packages)} crates.io lock entries, all in `{index_name}` ({len(members)} files, "
        f"{raw} raw bytes, {len(tar_bytes)} gz bytes)",
        f"cold `cargo fetch --locked` {fetch_seconds}s; offline resolution {probe['seconds']}s",
    ])


def git_blob_commit(product):
    return subprocess.run(["git", "-C", product, "rev-parse", "HEAD"],
                          stdout=subprocess.PIPE, text=True, check=True).stdout.strip()


# ---------------------------------------------------------------- consumer


def gh_api(path, binary=False):
    proc = subprocess.run(["gh", "api", path], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode:
        raise Rejected(f"gh api {path}: {proc.stderr.decode(errors='replace').strip()}")
    return proc.stdout if binary else json.loads(proc.stdout)


class Rejected(Exception):
    """The seed is unusable: a miss, never a failure. Cargo fetches online instead."""


def fetch_seed(run_id, seed_sha):
    """Download and authenticate the seed; returns (manifest, artifact facts, tar bytes)."""
    repo = os.environ["GITHUB_REPOSITORY"]
    if not re.fullmatch(r"[0-9]+", run_id or ""):
        raise Rejected(f"seed-run {run_id!r} is not a run ID")
    if not re.fullmatch(r"[0-9a-f]{40}", seed_sha or ""):
        raise Rejected(f"seed-sha {seed_sha!r} is not a commit SHA")
    run = gh_api(f"repos/{repo}/actions/runs/{run_id}")
    checks = {
        "path": (run.get("path"), PRODUCER_PATH),
        "event": (run.get("event"), "push"),
        "head_branch": (run.get("head_branch"), PRODUCER_BRANCH),
        "conclusion": (run.get("conclusion"), "success"),
        "repository": (run["repository"]["full_name"], repo),
        "head_repository": ((run.get("head_repository") or {}).get("full_name"), repo),
    }
    bad = {k: v for k, v in checks.items() if v[0] != v[1]}
    if bad:
        raise Rejected(f"run {run_id} is not a trusted producer run: {bad}")
    found = [a for a in gh_api(f"repos/{repo}/actions/runs/{run_id}/artifacts?name={ARTIFACT}")["artifacts"]
             if not a["expired"] and (a.get("workflow_run") or {}).get("id") == int(run_id)]
    if len(found) != 1:
        raise Rejected(f"run {run_id} has {len(found)} live {ARTIFACT} artifacts")
    artifact = found[0]
    data = gh_api(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip", binary=True)
    digest = artifact.get("digest")
    if digest and digest != "sha256:" + sha256(data):
        raise Rejected(f"artifact {artifact['id']} zip digest mismatch")
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        if sorted(z.namelist()) != sorted([TARBALL, MANIFEST]):
            raise Rejected(f"artifact holds {z.namelist()}")
        manifest = json.loads(z.read(MANIFEST))
        tar_bytes = z.read(TARBALL)
    lock_blob = gh_api(f"repos/{repo}/contents/Cargo.lock?ref={seed_sha}")["sha"]
    checks = {
        "os": (manifest.get("os"), OS),
        "sha": (manifest.get("sha"), seed_sha),
        "lock_blob": (manifest.get("lock_blob"), lock_blob),
        "seed_run": (manifest.get("seed_run"), run_id),
        "carrier_sha": (manifest.get("carrier_sha"), run.get("head_sha")),
        "tar_sha256": (manifest.get("tar_sha256"), sha256(tar_bytes)),
    }
    bad = {k: v for k, v in checks.items() if v[0] != v[1]}
    if bad:
        raise Rejected(f"seed manifest does not match: {bad}")
    if not INDEX_DIR.match(manifest.get("index_dir", "")):
        raise Rejected(f"index dir {manifest.get('index_dir')!r}")
    return manifest, {"artifact_id": artifact["id"], "zip_bytes": len(data), "digest_checked": bool(digest)}, tar_bytes


def safe_extract(tar_bytes, index_name, home):
    """Regular files only, below `<index_name>/config.json` or `<index_name>/.cache/`.
    Every member is validated before anything is written."""
    root = os.path.realpath(os.path.join(home, "registry", "index"))
    with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:gz") as tar:
        members, total = tar.getmembers(), 0
        for m in members:
            parts = m.name.split("/")
            if (not m.isreg() or m.name.startswith("/") or "\\" in m.name or ":" in m.name
                    or any(p in ("", ".", "..") for p in parts) or parts[0] != index_name
                    or not (parts[1:] == ["config.json"]
                            or (len(parts) >= 4 and parts[1] == ".cache" and all(ENTRY.match(p) for p in parts[2:])))
                    or m.size > MAX_MEMBER):
                raise Rejected(f"unsafe or unexpected tar member {m.name!r} ({m.type!r}, {m.size} bytes)")
            total += m.size
            if total > MAX_TOTAL:
                raise Rejected("seed exceeds size limit")
            # A restored home could hold a symlinked directory; never write through one.
            if os.path.commonpath([root, os.path.realpath(os.path.join(root, *parts[:-1]))]) != root:
                raise Rejected(f"{m.name} escapes the index directory")
        written = []
        for m in members:
            parts = m.name.split("/")
            dest = os.path.join(root, *parts)
            os.makedirs(os.path.dirname(dest), exist_ok=True)
            tmp = dest + ".warm-sparse-tmp"
            with tar.extractfile(m) as src, open(tmp, "wb") as dst:
                shutil.copyfileobj(src, dst)
            os.replace(tmp, dest)  # seed wins over a stock file: it is the exact parent lock's
            if parts[1] == ".cache":
                written.append("/".join(parts[2:]))
    return written, total


def restore(_args):
    started = time.monotonic()
    home = cargo_home()
    os.makedirs(STATE, exist_ok=True)
    run_id, seed_sha = os.environ.get("SEED_RUN", ""), os.environ.get("SEED_SHA", "")
    packages = lock_packages("Cargo.lock")
    record = {"os": OS, "seed_run": run_id, "seed_sha": seed_sha, "tools": tool_versions(),
              "lock_registry_packages": len(packages), "stock_crates": {},
              "stock_index_dirs": registry_dirs(home, "index")}
    for d in registry_dirs(home, "cache"):
        record["stock_crates"][d] = len(crate_files(home, d))
    record["stock_index_misses"] = {
        d: index_misses(os.path.join(home, "registry", "index", d), packages) for d in record["stock_index_dirs"]}

    # 1. What the production cache readers alone left (rust-cache already ran).
    #    A failure here costs well under a second: Cargo stops at the first miss.
    record["probe_stock"], _ = offline_probe(".")
    log(f"stock-only offline resolution: {record['probe_stock']}")

    # 2. Seed: authenticated, then extracted over the stock index.
    seeded_index = None
    if not run_id:
        record["seed"] = "absent"
    else:
        try:
            t = time.monotonic()
            manifest, artifact, tar_bytes = fetch_seed(run_id, seed_sha)
            record["download_seconds"] = round(time.monotonic() - t, 3)
            t = time.monotonic()
            files, raw = safe_extract(tar_bytes, manifest["index_dir"], home)
            record["extract_seconds"] = round(time.monotonic() - t, 3)
            record.update(seed="hit", artifact=artifact, seed_files=len(files), seed_index_files=files,
                          seed_raw_bytes=raw,
                          seed_lock_blob=manifest["lock_blob"], seed_carrier_sha=manifest["carrier_sha"],
                          seed_tools=manifest["tools"], seed_index_dir=manifest["index_dir"])
            seeded_index = manifest["index_dir"]
            if manifest["tools"]["cargo"] != record["tools"]["cargo"]:
                print(f"::warning::seed built by {manifest['tools']['cargo']}, "
                      f"consumer runs {record['tools']['cargo']}", flush=True)
        except Rejected as err:
            record["seed"] = f"rejected: {err}"
            print(f"::warning::sparse index seed rejected, Cargo will fetch online: {err}", flush=True)

    # 3. Misses against THIS checkout's Cargo.lock: index entries by file, and
    #    anything else (a .crate archive Cargo needs offline) by the probe.
    #    Fetched online now, before any compilation.
    index_name = seeded_index or next(iter(record["stock_index_dirs"]), None)
    index_dir = os.path.join(home, "registry", "index", index_name) if index_name else None
    record["index_misses"] = index_misses(index_dir, packages) if index_dir else ["<no index>"]
    record["probe_seeded"], _ = offline_probe(".")
    log(f"seeded offline resolution (+ unpack of host sources): {record['probe_seeded']}")
    index_name = record["probe_seeded"].get("index_dir") or index_name
    before = set(crate_files(home, index_name)) if index_name else set()
    record["crates_before_fetch"] = sorted(before)
    present = before

    if record["index_misses"] or not record["probe_seeded"]["ok"]:
        log(f"preflight fetch: {len(record['index_misses'])} index miss(es) {record['index_misses'][:10]}; "
            f"probe {'ok' if record['probe_seeded']['ok'] else record['probe_seeded']['error'][:2]}")
        proc, seconds = timed(["cargo", "fetch", "--locked", "--target", host_triple()], capture=False)
        record["preflight_fetch"] = {"exit": proc.returncode, "seconds": seconds}
        if proc.returncode:
            write_record(record, started)
            raise SystemExit(f"::error::cargo fetch --locked exited {proc.returncode} before compilation")
        record["probe_after_fetch"], _ = offline_probe(".")
        if not record["probe_after_fetch"]["ok"]:
            write_record(record, started)
            raise SystemExit("::error::registry still incomplete after cargo fetch: "
                             f"{record['probe_after_fetch']['error']}")
        index_name = record["probe_after_fetch"].get("index_dir") or index_name
        present = set(crate_files(home, index_name)) if index_name else set()
        record["crate_misses_fetched"] = sorted(present - before)
        if index_name:
            record["index_misses_after_fetch"] = index_misses(
                os.path.join(home, "registry", "index", index_name), packages)
    else:
        record["preflight_fetch"] = None
        record["crate_misses_fetched"] = []
    # Pure offline resolution startup: every host source is unpacked by now.
    record["probe_startup"], _ = offline_probe(".")
    record["crates_after_fetch"] = sorted(present)
    record["index_dir"] = index_name
    write_record(record, started)
    stock, seeded, startup = record["probe_stock"], record["probe_seeded"], record["probe_startup"]
    summary([
        f"### Sparse index ({OS}): {record['seed'].split(':')[0]}",
        f"stock-only offline resolution: {'ok' if stock['ok'] else 'FAILED'} ({stock['seconds']}s) "
        f"{(stock.get('error') or [''])[0]}; stock index misses vs Cargo.lock "
        f"{ {d: len(m) for d, m in record['stock_index_misses'].items()} }",
        f"seeded offline resolution + unpack: {'ok' if seeded['ok'] else 'FAILED'} ({seeded['seconds']}s); "
        f"offline resolution startup {startup['seconds']}s",
        f"misses: {len(record['index_misses'])} index entries, {len(record['crate_misses_fetched'])} .crate "
        f"fetched; preflight fetch {record['preflight_fetch']}",
        f"total {record['seconds']}s",
    ])


def write_record(record, started):
    record["seconds"] = round(time.monotonic() - started, 3)
    with open(os.path.join(STATE, "consumer.json"), "w", encoding="utf-8") as f:
        json.dump(record, f, indent=2, sort_keys=True)
    slim = {k: v for k, v in record.items()
            if k not in ("crates_before_fetch", "crates_after_fetch", "seed_index_files")}
    print("WARM-SPARSE-JSON: " + json.dumps(slim, sort_keys=True), flush=True)


# ---------------------------------------------------------------- coverage

PKG_ID = [
    re.compile(r"^registry\+https://github\.com/rust-lang/crates\.io-index#(?P<name>[^@]+)@(?P<version>\S+)$"),
    re.compile(r"^(?P<name>\S+) (?P<version>\S+) \(registry\+https://github\.com/rust-lang/crates\.io-index\)$"),
]


def coverage(args):
    """Exact compiled package-target accounting; informational, never fails the job."""
    if args.what == "tests":
        spec = importlib.util.spec_from_file_location("warm_tests", os.path.join("scripts", "warm-tests.py"))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        invocations = [["test", "--no-run", *module.SELECTORS[args.lane]], ["build", "-p", "omgui-sandbox-stub"]]
    else:
        invocations = [["build", "-p", "omgui", "-p", "omgui-sandbox-stub"]]
    try:
        with open(os.path.join(STATE, "consumer.json"), encoding="utf-8") as f:
            record = json.load(f)
    except FileNotFoundError:
        print("::warning::no consumer.json: warm-sparse restore did not run", flush=True)
        return
    home = cargo_home()
    index_name = record.get("index_dir")
    # Entry files the seed wrote into the directory Cargo actually used.
    seeded = set(record.get("seed_index_files", [])) if record.get("seed_index_dir") == index_name else set()
    before = set(record.get("crates_before_fetch", []))
    after_fetch = set(record.get("crates_after_fetch", []))
    now = set(crate_files(home, index_name)) if index_name else set()

    units, packages, not_fresh, failed = [], set(), [], []
    for inv in invocations:
        cmd = ["cargo", *inv, "--profile", "ci", "--locked", "--offline", "--message-format", "json"]
        proc, seconds = timed(cmd)
        if proc.returncode:
            failed.append({"cmd": inv, "exit": proc.returncode, "seconds": seconds})
        for line in proc.stdout.splitlines():
            if not line.startswith("{"):
                continue
            msg = json.loads(line)
            if msg.get("reason") != "compiler-artifact":
                continue
            for pat in PKG_ID:
                m = pat.match(msg["package_id"])
                if m:
                    break
            else:
                continue  # workspace member
            key = (m["name"], m["version"])
            packages.add(key)
            units.append((*key, "/".join(msg["target"]["kind"]), msg["target"]["name"]))
            if not msg.get("fresh"):
                not_fresh.append(f"{m['name']}@{m['version']}:{msg['target']['name']}")
    units = sorted(set(units))
    crates = {f"{n}-{v}.crate" for n, v in packages}
    index_dir = os.path.join(home, "registry", "index", index_name) if index_name else None
    result = {
        "registry_package_targets": len(units),
        "registry_packages": len(packages),
        "index_entries_missing_now": index_misses(index_dir, sorted(packages)) if index_dir else ["<no index>"],
        "index_from_seed": sum(1 for n, _ in packages if index_relpath(n) in seeded),
        "crate_from_stock_cache": len(crates & before),
        "crate_from_preflight_fetch": len(crates & (after_fetch - before)),
        "crate_fetched_during_compile": sorted(crates & (now - after_fetch)),
        "crate_absent": sorted(crates - now),
        "units_not_fresh": sorted(set(not_fresh)),
        "failed": failed,
    }
    print("WARM-SPARSE-COVERAGE: " + json.dumps(result, sort_keys=True), flush=True)
    print("WARM-SPARSE-UNITS: " + json.dumps(units), flush=True)
    summary([
        f"### Sparse index compiler coverage ({OS}, {args.what} {args.lane or ''})",
        f"{result['registry_package_targets']} registry package-targets from {result['registry_packages']} packages; "
        f"index from seed {result['index_from_seed']}, missing now {len(result['index_entries_missing_now'])}",
        f".crate: stock {result['crate_from_stock_cache']}, preflight {result['crate_from_preflight_fetch']}, "
        f"during compile {len(result['crate_fetched_during_compile'])}, absent {len(result['crate_absent'])}",
        f"units not fresh (coverage run compiled them): {len(not_fresh)}; failed invocations {failed}",
    ])
    if failed or not_fresh or result["crate_fetched_during_compile"]:
        print("::warning::sparse coverage: see WARM-SPARSE-COVERAGE", flush=True)


def summary(lines):
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write("\n\n".join(lines) + "\n\n")
    for line in lines:
        log(line)


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("seed")
    p.add_argument("--product", required=True)
    p.add_argument("--out", required=True)
    sub.add_parser("restore")
    p = sub.add_parser("coverage")
    p.add_argument("what", choices=["tests", "package"])
    p.add_argument("lane", nargs="?")
    args = parser.parse_args()
    if args.cmd == "coverage" and args.what == "tests" and args.lane not in ("default", "remote-video"):
        parser.error("coverage tests needs a lane: default or remote-video")
    {"seed": seed, "restore": restore, "coverage": coverage}[args.cmd](args)


if __name__ == "__main__":
    main()
