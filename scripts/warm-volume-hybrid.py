#!/usr/bin/env python3
"""Windows warm-target restore with the Cargo registry mounted from one pinned registry volume.

The hybrid arm restores the warm seed (scripts/warm-target.py) and then reads the production
compiler cache. On Windows the seed's cargo-home part (48.6k small files) is the slow part of
that restore, so here it comes from the NTFS VHDX that ONE explicit trusted push of
.github/workflows/warm-regvolume.yml produced (PRODUCER below, scripts/warm-regvolume.py at its
carrier). Nothing about that producer is discovered: run, attempt, carrier commit, artifact ID,
artifact digest, image digests, tree digests and the producer's tooling digest are pinned and
each is re-checked against the API and the artifact's own manifest before anything is mounted.

restore (Windows):
  concurrently  mount (below)  ||  warm-target.py restore --skip-cargo-home (target parts only)
  both hit                -> registry is the mounted volume, target/ is restored: hit
  volume miss, target hit -> the volume is gone; the full original warm-target restore runs
                             (target parts again + the cargo-home tar). Its result is the result.
  target miss             -> the volume is detached; hit=false, so the caller runs production's
                             read-only rust-cache + sccache fallback, exactly as before.
  Exactly one `WARM-REGVOLUME: hit|miss` and one `WARM-TARGET: hit|miss` line reach the log; the
  concurrent tools' own logs are re-emitted with a `[volume]`/`[target-parts]` prefix.
  Nothing here runs cargo or rustc, and nothing is retried after cargo starts.

mount (Windows): the regvolume.json + registry.vhdx.zst artifact of the pinned producer run
  (cross-run, read-only download), checked as:
  - run: this repository (no fork), the warm-regvolume.yml workflow, a push to
    ci/warm-regvolume-lab at the pinned carrier, which is still on that branch, the pinned
    attempt, and the whole run plus every job of that attempt completed successfully;
  - producer job: exactly one `regvolume producer`, completed/success, at the carrier;
  - artifact: the pinned immutable ID, listed exactly once in that run, the pinned digest,
    not expired, from that run/carrier/branch; the downloaded zip hashes to that digest;
  - manifest: schema, the producer run/attempt/carrier/job, the producer's tool digest == the
    carrier's scripts, the pinned image and tree digests, and its seed identity == the seed
    identity recomputed here from the seed run warm-target restores (run, attempt, carrier,
    product, runner image, CARGO_HOME path, manifest and part digests, files, bytes);
  - this job: runner image == the seed's, Cargo.lock == the seed product's, CARGO_HOME == the
    seed's, enough disk; zst and vhdx sha256/bytes while streaming to this job's own disk;
  - only then attach + mount at $CARGO_HOME/registry (warm-regvolume.py: NTFS, label, no drive
    letter, only index/cache/src, realpath == the seed's paths). The image is this job's
    private copy: the shared artifact cannot be written, and nothing is uploaded or released.

unmount   detach what mount attached (no-op when nothing is mounted)
unittest  local tests: no mounts, no cargo, no network
"""

from __future__ import annotations

import argparse
import concurrent.futures
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path


def _load(name: str, file: str):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


wv = _load("warm_regvolume", "warm-regvolume.py")
wt = wv.wt  # one warm-target module, so Miss is one class
Miss = wt.Miss
log = wt.log

# The one producer run this arm may mount. Pinned from the API and the producer job's log
# (manifest printed by warm-regvolume.py produce). tool_digest is sha256 of the carrier's
# scripts as a Windows runner checks them out (CRLF): `git show <carrier>:scripts/<f> |
# sed 's/$/\r/' | sha256sum`.
PRODUCER = {
    "workflow": ".github/workflows/warm-regvolume.yml",
    "event": "push",
    "branch": "ci/warm-regvolume-lab",
    "run": 47706536752,
    "attempt": 1,
    "carrier": "3e18030ec68e3a1c9a741db2552a6c385416073d",
    "job": "regvolume producer",
    "job_key": "produce",
    # retention-days: 1 on the carrier; the API reports expires_at 2026-12-07T21:54:08Z, after which
    # every mount is a (cleaned-up) miss and the full tar restore decides.
    "artifact_id": 16011666747,
    "artifact_digest": "sha256:cd5df36be5d7fcaeff35aca422e5efc45eb5922cc267abb3ee2705873d4caaad",
    "tool_digest": {
        "warm-regvolume.py": "f1802d6c8653a9f2b67364c28af9ce077973c3e5d1281fe53e1ec7ab1be436d1",
        "warm-target.py": "c72745d52aa1de4fe6284de27e1e7f4c23fb61b65d01b9855f0491c17ad7be46",
    },
    "image_sha256": "2a2a9a92fd2b261f534a40ce525bbae7467db2679bcb50f8c54f54c58ad4f9ad",
    "image_bytes": 1514143744,
    "zst_sha256": "1d8c40b59933a82fcadc86f658199fceabe6b9dbb718dd8ea1731d19bf3f785f",
    "zst_bytes": 285123879,
    "listing_sha256": "aa27faea84a55ac28aec9991794d1f87db4804365b31f46cb7b220e1dc4b1fc4",
    "content_sha256": "bc5a4d41fb7b50f9d6c4838a28fc42c4355bdb524a9da43e00310a27deca6c4d",
    "seed_run": 47701592294,
}
LOCK = "Cargo.lock"


# ---------------------------------------------------------------- producer provenance


def producer_problems(run: dict, jobs: list[dict], repo: str, pin: dict = PRODUCER) -> list[str]:
    repo_obj, head = run.get("repository") or {}, run.get("head_repository") or {}
    producer = [j for j in jobs if j.get("name") == pin["job"]]
    checks = {
        f"run {pin['run']}": run.get("id") == pin["run"],
        f"repository {repo}": repo_obj.get("full_name") == repo,
        "head repository (no forks)": head.get("full_name") == repo and head.get("id") == repo_obj.get("id"),
        f"workflow {pin['workflow']}": (run.get("path") or "").split("@")[0] == pin["workflow"],
        f"event {pin['event']}": run.get("event") == pin["event"],
        f"branch {pin['branch']}": run.get("head_branch") == pin["branch"],
        f"carrier {pin['carrier']}": run.get("head_sha") == pin["carrier"],
        f"attempt {pin['attempt']}": run.get("run_attempt") == pin["attempt"],
        "whole run completed successfully": (run.get("status"), run.get("conclusion")) == ("completed", "success"),
        "every job of the attempt completed successfully": bool(jobs) and all(
            (j.get("status"), j.get("conclusion")) == ("completed", "success") for j in jobs),
        f"one successful {pin['job']!r} job at the carrier": len(producer) == 1
        and (producer[0].get("status"), producer[0].get("conclusion"), producer[0].get("head_sha"),
             producer[0].get("run_id"), producer[0].get("run_attempt"))
        == ("completed", "success", pin["carrier"], pin["run"], pin["attempt"]),
    }
    return [k for k, ok in checks.items() if not ok]


def artifact_problems(art: dict, listed: list[dict], pin: dict = PRODUCER) -> list[str]:
    wr = art.get("workflow_run") or {}
    checks = {
        f"artifact id {pin['artifact_id']}": art.get("id") == pin["artifact_id"],
        f"name {wv.ARTIFACT}": art.get("name") == wv.ARTIFACT,
        f"digest {pin['artifact_digest']}": art.get("digest") == pin["artifact_digest"],
        "not expired": art.get("expired") is False,
        "from the producer run/carrier/branch": (wr.get("id"), wr.get("head_sha"), wr.get("head_branch"))
        == (pin["run"], pin["carrier"], pin["branch"]),
        "listed exactly once in the producer run, same id and digest": len(listed) == 1
        and (listed[0].get("id"), listed[0].get("digest")) == (pin["artifact_id"], pin["artifact_digest"]),
    }
    return [k for k, ok in checks.items() if not ok]


def manifest_problems(man: dict, seed: dict, pin: dict = PRODUCER) -> list[str]:
    prod, image, tree = man.get("producer") or {}, man.get("image") or {}, man.get("tree") or {}
    checks = {
        f"schema {wv.SCHEMA}": man.get("schema") == wv.SCHEMA,
        "seed identity == the seed run restored here (recomputed)": man.get("seed") == seed,
        f"seed run {pin['seed_run']}": seed.get("run") == pin["seed_run"],
        "producer run/attempt/carrier/job == pinned": (str(prod.get("run_id")), str(prod.get("run_attempt")),
                                                       prod.get("sha"), prod.get("job"))
        == (str(pin["run"]), str(pin["attempt"]), pin["carrier"], pin["job_key"]),
        "producer tooling == carrier scripts": prod.get("tool_digest") == pin["tool_digest"],
        "producer runner image OS == seed's": prod.get("image_os") == (seed.get("image") or {}).get("ImageOS"),
        f"image {wv.IMAGE_ZST}, NTFS {wv.LABEL}": (image.get("zst_file"), image.get("filesystem"), image.get("label"))
        == (wv.IMAGE_ZST, "NTFS", wv.LABEL),
        "image digests == pinned": (image.get("sha256"), image.get("bytes"), image.get("zst_sha256"), image.get("zst_bytes"))
        == (pin["image_sha256"], pin["image_bytes"], pin["zst_sha256"], pin["zst_bytes"]),
        "tree == seed part (files, bytes)": (tree.get("files"), tree.get("bytes")) == (seed.get("files"), seed.get("raw_bytes")),
        "tree digests == pinned": (tree.get("listing_sha256"), tree.get("content_sha256"))
        == (pin["listing_sha256"], pin["content_sha256"]),
    }
    return [k for k, ok in checks.items() if not ok]


def job_problems(seed: dict, seed_manifest: dict, root: Path, env, free: int, need: int) -> list[str]:
    """This job against the seed: runner image, Cargo.lock, disk (CARGO_HOME is in the seed identity)."""
    image = seed.get("image") or {}
    lock = root / LOCK
    want_lock = (seed_manifest.get("files") or {}).get(LOCK)
    checks = {
        "runner image == seed's": bool(image) and all(env.get(k, "") == v for k, v in image.items())
        and set(image) == set(wt.IMAGE_ENV),
        f"{LOCK} == seed product's": bool(want_lock) and lock.is_file() and wt.file_hash(lock) == want_lock,
        f"disk {wt.gib(free)} free >= {wt.gib(need)}": free >= need,
    }
    return [k for k, ok in checks.items() if not ok]


def seed_manifest(api, seed: dict, work: Path) -> dict:
    """The seed's warm-seed.json, the exact artifact digest seed_preflight accepted."""
    name = f"warm-seed-{wv.OS}-manifest"
    arts = api.get(f"actions/runs/{seed['run']}/artifacts?name={name}&per_page=100")["artifacts"]
    if len(arts) != 1 or arts[0].get("digest") != seed["manifest_digest"]:
        raise Miss(f"seed run {seed['run']} {name}: {[(a.get('id'), a.get('digest')) for a in arts]}")
    wv.check_artifact(arts[0], seed["run"])
    return wt.download_manifest(api, arts[0], work)


def producer_artifact(api, repo: str, pin: dict = PRODUCER) -> dict:
    run = api.get(f"actions/runs/{pin['run']}")
    jobs = api.get(f"actions/runs/{pin['run']}/attempts/{pin['attempt']}/jobs?per_page=100")["jobs"]
    problems = producer_problems(run, jobs, repo, pin)
    if problems:
        raise Miss(f"producer run {pin['run']}: " + "; ".join(problems))
    wt.check_carrier(api, run)  # the carrier is still on the trusted branch (tip or ancestor)
    art = api.get(f"actions/artifacts/{pin['artifact_id']}")
    listed = api.get(f"actions/runs/{pin['run']}/artifacts?name={wv.ARTIFACT}&per_page=100")["artifacts"]
    problems = artifact_problems(art, listed, pin)
    if problems:
        raise Miss(f"producer artifact {pin['artifact_id']}: " + "; ".join(problems))
    return art


# ---------------------------------------------------------------- mount


def cmd_mount(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    reg = wt.cargo_home() / "registry"
    work = Path(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir()) / "regvolume"
    image, state = work / wv.IMAGE, work / wv.STATE
    timings: dict[str, float] = {}
    start = clock = time.monotonic()
    aside, created, prepared, attached = None, False, False, False

    def lap(name: str) -> None:
        nonlocal clock
        now = time.monotonic()
        timings[name] = round(now - clock, 2)
        clock = now

    try:
        if not wv.WINDOWS:
            raise Miss("registry volumes are Windows-only")
        if work.exists():
            raise Miss(f"{work} exists (mount runs once per job)")
        work.mkdir(parents=True)
        created = True
        api = wv.api_from(args)
        seed, _ = wv.seed_preflight(api, args, work)
        sm = seed_manifest(api, seed, work)
        art = producer_artifact(api, args.repo)
        target_raw = sum(p["raw_bytes"] for p in sm.get("seed_parts") or [] if p.get("base") == "repo")
        need = PRODUCER["zst_bytes"] + PRODUCER["image_bytes"] + target_raw + wt.HEADROOM
        problems = job_problems(seed, sm, root, os.environ, shutil.disk_usage(work).free, need)
        if problems:
            raise Miss("this job: " + "; ".join(problems))
        lap("preflight")
        zpath = work / "regvolume.zip"
        wv.download(api, art, zpath)  # sha256 == the pinned API digest
        lap("download")
        with zipfile.ZipFile(zpath) as zf:
            wv.require_members(zf, [wv.IMAGE_ZST, wv.MANIFEST], wv.ARTIFACT)
            man = json.loads(zf.read(wv.MANIFEST))
            problems = manifest_problems(man, seed)
            if problems:
                raise Miss("regvolume manifest: " + "; ".join(problems))
            with zf.open(wv.IMAGE_ZST) as src:
                zsha, sha, n = wv.unzstd(src, image)
        zpath.unlink()
        if (zsha, sha, n) != (PRODUCER["zst_sha256"], PRODUCER["image_sha256"], PRODUCER["image_bytes"]):
            raise Miss(f"image digests {zsha}/{sha}/{n} != pinned")
        lap("decompress")
        aside = wv.prepare_mount_point(reg)
        prepared = True
        # Recorded before attaching: if a detach ever fails, `unmount` (and the restore
        # orchestration) still knows a volume may sit at the registry path.
        state.write_text(json.dumps({"image": str(image), "mount": str(reg), "aside": str(aside or "")}),
                         encoding="utf-8")
        attached = True  # from here a failure must try to detach
        info = wv.attach(image, reg, fresh=False)
        wv.check_mounted(reg)
        lap("mount")
    except Exception as e:  # noqa: BLE001 - any failure (Miss, network, OS) is a miss, cleaned up
        reason = " ".join(f"{e if isinstance(e, Miss) else f'{type(e).__name__}: {e}'}".split())
        if attached:
            try:
                wv.detach(image, reg)
            except Exception as d:  # noqa: BLE001
                log(f"warm-volume-hybrid: detach after failure: {d}")
                wt.write_outputs(**{"reg-hit": "false", "reg-reason": reason, "reg-detached": "false"})
                return 1  # the state file stays: the caller must not build on this registry path
        if prepared:
            wv.undo_mount_point(reg, aside)
        if created:
            shutil.rmtree(work, ignore_errors=True)
        log(f"warm-volume-hybrid: volume miss: {reason}")
        wt.write_outputs(**{"reg-hit": "false", "reg-reason": reason})
        return 0
    total = time.monotonic() - start
    log(f"warm-volume-hybrid: mounted {wv.IMAGE} at {reg} {json.dumps(timings)} volume {info}")
    wt.write_outputs(**{"reg-hit": "true", "reg-reason": f"mounted producer run {PRODUCER['run']} artifact "
                        f"{PRODUCER['artifact_id']}", "reg-seconds": f"{total:.1f}",
                        **{f"reg-{k}-seconds": str(v) for k, v in timings.items()}})
    return 0


# ---------------------------------------------------------------- restore


def run_tool(cmd: list[str], outdir: Path, name: str) -> tuple[int, str, dict[str, str], float]:
    """Run one tool with its own GITHUB_OUTPUT; return (exit code, log, outputs, end time)."""
    out = outdir / f"{name}.out"
    env = dict(os.environ, GITHUB_OUTPUT=str(out), PYTHONUNBUFFERED="1")
    p = subprocess.run(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                       encoding="utf-8", errors="replace")
    outputs = {}
    if out.is_file():
        for line in out.read_text(encoding="utf-8").splitlines():
            k, sep, v = line.partition("=")
            if sep:
                outputs[k] = v
    return p.returncode, p.stdout, outputs, time.monotonic()


def emit(text: str, prefix: str = "", keep: str = "") -> None:
    """Re-emit a tool's log; with a prefix, only lines starting with `keep` stay unprefixed."""
    for line in text.splitlines():
        log(line if not prefix or (keep and line.startswith(keep)) else f"{prefix} {line}")


TARGET_KEYS = ("hit", "reason", "seed-sha", "changed", "removed", "seconds")


def orchestrate(cmds: dict[str, list[str]], workdir: Path) -> tuple[int, dict[str, str]]:
    """Run mount || target-parts, then decide; returns (exit code, step outputs)."""
    t0 = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        fv = pool.submit(run_tool, cmds["mount"], workdir, "volume")
        ft = pool.submit(run_tool, cmds["target"], workdir, "target")
        vrc, vlog, vout, vend = fv.result()
        trc, tlog, tout, tend = ft.result()
    vol_hit = vrc == 0 and vout.get("reg-hit") == "true"
    tgt_hit = trc == 0 and tout.get("hit") == "true"
    timing = (f"target-parts={tend - t0:.1f}s registry={vend - t0:.1f}s "
              f"concurrent-wall={max(vend, tend) - t0:.1f}s")
    log("::group::registry volume")
    emit(vlog, "[volume]")
    log("::endgroup::")
    log("::group::target parts (cargo-home skipped)")
    # Unprefixed WARM-TARGET line = the authoritative verdict; a fallback restore replaces it.
    emit(tlog, "[target-parts]", keep="" if tgt_hit and not vol_hit else "WARM-TARGET: ")
    log("::endgroup::")
    outputs = {"reg-hit": "false", "reg-reason": vout.get("reg-reason") or f"mount exited {vrc}",
               "reg-seconds": vout.get("reg-seconds", ""), "restore-wall": ""}

    def detach(why: str) -> bool:
        urc, ulog, _, _ = run_tool(cmds["unmount"], workdir, "unmount")
        emit(ulog, "[unmount]")
        if urc:
            log(f"::error::warm-volume-hybrid: could not detach the registry volume ({why}); "
                "CARGO_HOME/registry is in an unknown state")
        return urc == 0

    if trc != 0 and "hit" not in tout:  # the tool itself failed (not a miss): fail as the original step would
        detach("warm-target failed")
        log(f"::error::warm-target restore exited {trc}")
        return trc or 1, outputs
    if not tgt_hit:
        if vol_hit and not detach("target miss"):
            return 1, outputs
        outputs["reg-reason"] = f"target parts missed ({tout.get('reason', '')}); production fallback"
        log(f"WARM-REGVOLUME: miss reason={outputs['reg-reason']} {timing}")
        outputs.update({k: tout.get(k, "") for k in TARGET_KEYS})
        outputs["hit"] = "false"
        outputs["restore-wall"] = f"{time.monotonic() - t0:.1f}"
        return 0, outputs
    if vol_hit:
        outputs.update({"reg-hit": "true", "reg-reason": vout.get("reg-reason", "")})
        outputs.update({k: tout.get(k, "") for k in TARGET_KEYS})
        outputs["restore-wall"] = f"{max(vend, tend) - t0:.1f}"
        log(f"WARM-REGVOLUME: hit run={PRODUCER['run']} artifact={PRODUCER['artifact_id']} {timing}")
        return 0, outputs
    # Volume miss with target parts restored: the full original tar restore decides.
    if not detach("volume miss"):
        return 1, outputs
    log(f"WARM-REGVOLUME: miss reason={outputs['reg-reason']} fallback=full-tar-restore {timing}")
    log("::group::full warm-target restore (tar cargo-home fallback)")
    frc, flog, fout, _ = run_tool(cmds["full"], workdir, "full")
    emit(flog)
    log("::endgroup::")
    if frc != 0 and "hit" not in fout:
        log(f"::error::warm-target restore exited {frc}")
        return frc or 1, outputs
    outputs.update({k: fout.get(k, "") for k in TARGET_KEYS})
    outputs["hit"] = fout.get("hit") or "false"
    outputs["restore-wall"] = f"{time.monotonic() - t0:.1f}"
    return 0, outputs


def cmd_restore(args: argparse.Namespace) -> int:
    here = Path(__file__).resolve()
    tool = here.with_name("warm-target.py")
    seed = ["--seed-run", args.seed_run, "--seed-sha", args.seed_sha, "--trusted-branches", args.trusted_branches]
    target = [sys.executable, str(tool), "restore", "--root", args.root, *seed, "--require-image", args.require_image]
    cmds = {
        "mount": [sys.executable, str(here), "mount", "--root", args.root, *seed],
        "target": [*target, "--skip-cargo-home"],
        "full": target,
        "unmount": [sys.executable, str(here), "unmount"],
    }
    work = Path(tempfile.mkdtemp(prefix="warm-volume-hybrid-", dir=os.environ.get("RUNNER_TEMP")))
    try:
        rc, outputs = orchestrate(cmds, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    wt.write_outputs(**outputs)
    return rc


def cmd_unmount(args: argparse.Namespace) -> int:
    try:
        return wv.cmd_unmount(args)
    except Exception as e:  # noqa: BLE001
        log(f"warm-volume-hybrid: unmount failed: {e}")
        return 1


# ---------------------------------------------------------------- local tests


def cmd_unittest(_: argparse.Namespace) -> int:
    import copy
    import unittest

    repo = "o/r"
    pin = PRODUCER
    good_seed = {"run": pin["seed_run"], "attempt": 1, "carrier_sha": "c" * 40, "branch": "ci/warm-track-lab",
                 "sha": "p" * 40, "image": {"ImageOS": "win25-vs2026", "ImageVersion": "1", "RUNNER_ARCH": "X64"},
                 "cargo_home": "C:\\Users\\runneradmin\\.cargo", "manifest_digest": "sha256:m",
                 "part_digest": "sha256:p", "part_sha256": "s", "files": 48585, "raw_bytes": 1261194416}

    def good_run() -> dict:
        return {"id": pin["run"], "repository": {"full_name": repo, "id": 1}, "head_repository": {"full_name": repo, "id": 1},
                "path": pin["workflow"], "event": "push", "head_branch": pin["branch"], "head_sha": pin["carrier"],
                "run_attempt": pin["attempt"], "status": "completed", "conclusion": "success"}

    def good_jobs() -> list[dict]:
        base = {"status": "completed", "conclusion": "success", "head_sha": pin["carrier"], "run_id": pin["run"],
                "run_attempt": pin["attempt"]}
        return [dict(base, name=n) for n in (pin["job"], "A stock tar registry", "B registry VHDX", "A/B verdict")]

    def good_art() -> dict:
        return {"id": pin["artifact_id"], "name": wv.ARTIFACT, "digest": pin["artifact_digest"], "expired": False,
                "workflow_run": {"id": pin["run"], "head_sha": pin["carrier"], "head_branch": pin["branch"]}}

    def good_man() -> dict:
        return {"schema": wv.SCHEMA, "seed": copy.deepcopy(good_seed),
                "producer": {"run_id": str(pin["run"]), "run_attempt": str(pin["attempt"]), "sha": pin["carrier"],
                             "job": pin["job_key"], "tool_digest": dict(pin["tool_digest"]), "image_os": "win25-vs2026"},
                "image": {"zst_file": wv.IMAGE_ZST, "filesystem": "NTFS", "label": wv.LABEL,
                          "sha256": pin["image_sha256"], "bytes": pin["image_bytes"],
                          "zst_sha256": pin["zst_sha256"], "zst_bytes": pin["zst_bytes"]},
                "tree": {"files": 48585, "bytes": 1261194416, "listing_sha256": pin["listing_sha256"],
                         "content_sha256": pin["content_sha256"]}}

    class T(unittest.TestCase):
        def setUp(self):
            self.dir = Path(tempfile.mkdtemp())
            self.addCleanup(shutil.rmtree, self.dir)

        # ------------------------------------------------ provenance gates
        def test_pinned_producer_run_passes(self):
            self.assertEqual(producer_problems(good_run(), good_jobs(), repo), [])
            self.assertEqual(artifact_problems(good_art(), [good_art()]), [])
            self.assertEqual(manifest_problems(good_man(), good_seed), [])

        def test_every_run_deviation_is_a_miss(self):
            cases = {
                "other run": ("id", 1),
                "fork": ("head_repository", {"full_name": "fork/r", "id": 2}),
                "other repository": ("repository", {"full_name": "x/y", "id": 1}),
                "other workflow": ("path", ".github/workflows/warm-seed.yml"),
                "pull request": ("event", "pull_request"),
                "other branch": ("head_branch", "main"),
                "other carrier": ("head_sha", "d" * 40),
                "re-run attempt": ("run_attempt", 2),
                "in flight": ("status", "in_progress"),
                "failed verdict": ("conclusion", "failure"),
            }
            for what, (k, v) in cases.items():
                run = good_run()
                run[k] = v
                with self.subTest(what):
                    self.assertTrue(producer_problems(run, good_jobs(), repo))

        def test_every_job_must_succeed_and_producer_is_unique(self):
            for i, change in ((0, {"conclusion": "failure"}), (2, {"conclusion": "skipped"}), (3, {"status": "in_progress"}),
                              (0, {"head_sha": "d" * 40}), (0, {"run_attempt": 2})):
                jobs = good_jobs()
                jobs[i].update(change)
                with self.subTest(i=i, change=change):
                    self.assertTrue(producer_problems(good_run(), jobs, repo))
            self.assertTrue(producer_problems(good_run(), good_jobs() + good_jobs()[:1], repo))
            self.assertTrue(producer_problems(good_run(), [], repo))

        def test_artifact_identity_is_immutable(self):
            cases = {"id": 1, "name": "warm-regvolume-linux", "digest": "sha256:" + "0" * 64, "expired": True,
                     "workflow_run": {"id": pin["run"], "head_sha": "d" * 40, "head_branch": pin["branch"]}}
            for k, v in cases.items():
                art = good_art()
                art[k] = v
                with self.subTest(k):
                    self.assertTrue(artifact_problems(art, [good_art()]))
            self.assertTrue(artifact_problems(good_art(), []))
            self.assertTrue(artifact_problems(good_art(), [good_art(), good_art()]))
            other = good_art()
            other["id"] = 7
            self.assertTrue(artifact_problems(good_art(), [other]))

        def test_manifest_content_is_bound_to_seed_producer_and_pins(self):
            edits = {
                "schema": lambda m: m.update(schema=2),
                "seed run": lambda m: m["seed"].update(run=1),
                "seed product": lambda m: m["seed"].update(sha="q" * 40),
                "seed part digest": lambda m: m["seed"].update(part_digest="sha256:x"),
                "seed CARGO_HOME": lambda m: m["seed"].update(cargo_home="D:\\cargo"),
                "seed image": lambda m: m["seed"]["image"].update(ImageVersion="2"),
                "producer run": lambda m: m["producer"].update(run_id="1"),
                "producer attempt": lambda m: m["producer"].update(run_attempt="2"),
                "producer carrier": lambda m: m["producer"].update(sha="d" * 40),
                "producer tooling": lambda m: m["producer"]["tool_digest"].update({"warm-target.py": "0"}),
                "producer image": lambda m: m["producer"].update(image_os="win22"),
                "image sha": lambda m: m["image"].update(sha256="0"),
                "zst sha": lambda m: m["image"].update(zst_sha256="0"),
                "filesystem": lambda m: m["image"].update(filesystem="ReFS"),
                "tree listing": lambda m: m["tree"].update(listing_sha256="0"),
                "tree content": lambda m: m["tree"].update(content_sha256="0"),
                "tree files": lambda m: m["tree"].update(files=1),
            }
            for what, edit in edits.items():
                man = good_man()
                edit(man)
                with self.subTest(what):
                    self.assertTrue(manifest_problems(man, good_seed))
            other_seed = dict(good_seed, run=1)
            self.assertTrue(manifest_problems(good_man(), other_seed))

        def test_job_gates_image_lock_and_disk(self):
            root = self.dir / "ws"
            root.mkdir()
            (root / LOCK).write_text("lock v1\n", encoding="utf-8")
            sm = {"files": {LOCK: wt.file_hash(root / LOCK)}}
            env = dict(good_seed["image"])
            self.assertEqual(job_problems(good_seed, sm, root, env, 10, 10), [])
            self.assertTrue(job_problems(good_seed, sm, root, dict(env, ImageVersion="2"), 10, 10))
            self.assertTrue(job_problems(good_seed, sm, root, {}, 10, 10))
            self.assertTrue(job_problems(good_seed, sm, root, env, 9, 10))
            self.assertTrue(job_problems(good_seed, {"files": {}}, root, env, 10, 10))
            (root / LOCK).write_text("lock v2\n", encoding="utf-8")
            self.assertTrue(job_problems(good_seed, sm, root, env, 10, 10))

        def test_pinned_tool_digest_is_this_branch_tooling_with_crlf(self):
            # A Windows checkout converts LF to CRLF; the producer hashed those bytes.
            for name, want in pin["tool_digest"].items():
                data = Path(__file__).with_name(name).read_bytes()
                if b"\r\n" not in data:
                    data = data.replace(b"\n", b"\r\n")
                with self.subTest(name):
                    self.assertEqual(wt.hashlib.sha256(data).hexdigest(), want)

        def test_mount_off_windows_is_a_clean_miss(self):
            if wv.WINDOWS:
                self.skipTest("Windows")
            out = self.dir / "out"
            os.environ["GITHUB_OUTPUT"] = str(out)
            os.environ["RUNNER_TEMP"] = str(self.dir / "tmp")
            try:
                args = argparse.Namespace(root=str(self.dir), seed_run="1", seed_sha="p", trusted_branches=["b"],
                                          repo=repo, token="t", api_url="http://127.0.0.1:9")
                self.assertEqual(cmd_mount(args), 0)
            finally:
                del os.environ["GITHUB_OUTPUT"], os.environ["RUNNER_TEMP"]
            self.assertIn("reg-hit=false", out.read_text(encoding="utf-8"))
            self.assertFalse((self.dir / "tmp" / "regvolume").exists())

        # ------------------------------------------------ launch / restore decisions
        def fake(self, name: str, rc: int = 0, outputs: dict | None = None, lines: tuple = (), sleep: float = 0.0
                 ) -> list[str]:
            calls = self.dir / "calls"
            code = (
                "import os, sys, time\n"
                f"time.sleep({sleep})\n"
                f"open({str(calls)!r}, 'a').write({name!r} + chr(10))\n"
                f"open(os.environ['GITHUB_OUTPUT'], 'a').write({''.join(f'{k}={v}' + chr(10) for k, v in (outputs or {}).items())!r})\n"
                f"print({chr(10).join(lines)!r})\n"
                f"sys.exit({rc})\n")
            return [sys.executable, "-c", code]

        def calls(self) -> list[str]:
            f = self.dir / "calls"
            return f.read_text().split() if f.exists() else []

        def run_case(self, cmds: dict) -> tuple[int, dict, str]:
            import contextlib
            import io

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc, out = orchestrate(cmds, self.dir)
            text = buf.getvalue()
            self.assertLessEqual(sum(line.startswith("WARM-TARGET: ") for line in text.splitlines()), 1, text)
            self.assertLessEqual(sum(line.startswith("WARM-REGVOLUME: ") for line in text.splitlines()), 1, text)
            return rc, out, text

        T_HIT = {"hit": "true", "reason": "restored", "seed-sha": "p", "changed": "0", "removed": "0", "seconds": "30"}
        T_MISS = {"hit": "false", "reason": "ImageVersion differs", "seed-sha": "", "changed": "", "removed": "", "seconds": ""}

        def cmds(self, mount, target, full=None, unmount=None) -> dict:
            return {"mount": mount, "target": target, "full": full or self.fake("full", outputs=self.T_HIT,
                                                                              lines=("WARM-TARGET: hit full",)),
                    "unmount": unmount or self.fake("unmount")}

        def test_both_hit_runs_concurrently_and_skips_fallbacks(self):
            start = time.monotonic()
            rc, out, text = self.run_case(self.cmds(
                self.fake("mount", outputs={"reg-hit": "true", "reg-reason": "mounted", "reg-seconds": "12"}, sleep=1.0),
                self.fake("target", outputs=self.T_HIT, lines=("WARM-TARGET: hit parts",), sleep=1.0)))
            self.assertLess(time.monotonic() - start, 1.9)  # concurrent, not 2 s serial
            self.assertEqual(rc, 0)
            self.assertEqual((out["hit"], out["reg-hit"], out["seconds"]), ("true", "true", "30"))
            self.assertEqual(sorted(self.calls()), ["mount", "target"])
            self.assertIn("\nWARM-TARGET: hit parts\n", "\n" + text)
            self.assertIn("\nWARM-REGVOLUME: hit ", "\n" + text)

        def test_volume_miss_detaches_then_full_tar_restore_decides(self):
            rc, out, text = self.run_case(self.cmds(
                self.fake("mount", outputs={"reg-hit": "false", "reg-reason": "artifact expired"}),
                self.fake("target", outputs=self.T_HIT, lines=("WARM-TARGET: hit parts",))))
            self.assertEqual(rc, 0)
            self.assertEqual((out["hit"], out["reg-hit"], out["reg-reason"]), ("true", "false", "artifact expired"))
            self.assertEqual(self.calls()[-2:], ["unmount", "full"])
            self.assertIn("\nWARM-REGVOLUME: miss reason=artifact expired fallback=full-tar-restore", "\n" + text)
            self.assertIn("\nWARM-TARGET: hit full\n", "\n" + text)
            self.assertIn("[target-parts] WARM-TARGET: hit parts", text)

        def test_full_tar_restore_miss_leaves_production_fallback(self):
            rc, out, _ = self.run_case(self.cmds(
                self.fake("mount", rc=1),  # crashed mount: still a miss
                self.fake("target", outputs=self.T_HIT),
                full=self.fake("full", outputs=self.T_MISS, lines=("WARM-TARGET: miss reason=x",))))
            self.assertEqual((rc, out["hit"], out["reg-hit"]), (0, "false", "false"))
            self.assertIn("full", self.calls())

        def test_target_miss_detaches_volume_and_never_runs_full_restore(self):
            rc, out, text = self.run_case(self.cmds(
                self.fake("mount", outputs={"reg-hit": "true", "reg-reason": "mounted"}),
                self.fake("target", outputs=self.T_MISS, lines=("WARM-TARGET: miss reason=ImageVersion differs",))))
            self.assertEqual((rc, out["hit"], out["reg-hit"]), (0, "false", "false"))
            self.assertIn("unmount", self.calls())
            self.assertNotIn("full", self.calls())
            self.assertIn("\nWARM-TARGET: miss reason=ImageVersion differs\n", "\n" + text)
            self.assertIn("\nWARM-REGVOLUME: miss reason=target parts missed", "\n" + text)

        def test_warm_target_failure_fails_the_step_after_detaching(self):
            rc, out, _ = self.run_case(self.cmds(
                self.fake("mount", outputs={"reg-hit": "true"}), self.fake("target", rc=2)))
            self.assertEqual(rc, 2)
            self.assertIn("unmount", self.calls())
            self.assertNotIn("full", self.calls())

        def test_undetachable_volume_fails_instead_of_building_on_it(self):
            rc, _, _ = self.run_case(self.cmds(
                self.fake("mount", outputs={"reg-hit": "false"}), self.fake("target", outputs=self.T_HIT),
                unmount=self.fake("unmount", rc=1)))
            self.assertEqual(rc, 1)
            self.assertNotIn("full", self.calls())

    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if result.wasSuccessful() else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("restore", help="Windows: mount || target parts, with the original fallbacks")
    s.add_argument("--root", default=".")
    s.add_argument("--seed-run", default="")
    s.add_argument("--seed-sha", default="")
    s.add_argument("--trusted-branches", required=True)
    s.add_argument("--require-image", choices=("true", "false"), default="true")
    s.set_defaults(fn=cmd_restore)
    s = sub.add_parser("mount", help="Windows: verify the pinned producer artifact, mount at $CARGO_HOME/registry")
    s.add_argument("--root", default=".")
    s.add_argument("--seed-run", required=True)
    s.add_argument("--seed-sha", required=True)
    s.add_argument("--trusted-branches", required=True, type=lambda v: [b.strip() for b in v.split(",") if b.strip()])
    s.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    s.add_argument("--api-url", default=os.environ.get("GITHUB_API_URL", "https://api.github.com"))
    s.add_argument("--token", default=os.environ.get("GH_TOKEN", ""))
    s.set_defaults(fn=cmd_mount)
    s = sub.add_parser("unmount", help="Windows: detach what mount attached")
    s.set_defaults(fn=cmd_unmount)
    s = sub.add_parser("unittest", help="local tests (no mounts, no cargo, no network)")
    s.set_defaults(fn=cmd_unittest)
    args = p.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
