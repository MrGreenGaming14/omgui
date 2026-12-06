#!/usr/bin/env python3
"""Tests for scripts/warm-ci.py: seed pack -> verified restore round trips and misses.

No cargo, rustc or mounts: the toolchain is faked, artifacts are served by a fake API,
the Windows registry volume is faked. Needs zstd and tar. Run: python3 scripts/warm-ci-test.py
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import os
import shutil
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("warm_ci", Path(__file__).with_name("warm-ci.py"))
wc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wc)

REPO = "owner/repo"
RUN_ID = 77
SEED_SHA = "a" * 40
BASE_SHA = "b" * 40
TOOLCHAIN = {"rustc": "rustc 1.99.0", "cargo": "cargo 1.99.0"}


class FakeApi:
    def __init__(self, run: dict, artifacts: list[dict], blobs: dict[str, bytes], compare: dict[str, str]):
        self.run, self.artifacts, self.blobs, self.compare = run, artifacts, blobs, compare
        self.opened: list[str] = []

    def get(self, path: str) -> dict:
        if path == f"actions/runs/{RUN_ID}":
            return self.run
        if path == f"actions/runs/{RUN_ID}/artifacts?per_page=100":
            return {"artifacts": self.artifacts}
        if path.startswith("compare/"):
            return {"status": self.compare.get(path.split("...")[1], "diverged")}
        raise wc.Miss(f"GET {path}: HTTP 404")

    def open(self, url: str):
        self.opened.append(url)
        return io.BytesIO(self.blobs[url])


class Seed(unittest.TestCase):
    """A tiny workspace, target and registry packed by the real seed code."""

    os_name = "linux"

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="warm-ci-test-"))
        self.ws, self.home, self.pack = self.tmp / "ws", self.tmp / "home", self.tmp / "pack"
        self.env = mock.patch.dict(os.environ, {
            "CARGO_HOME": str(self.home), "GITHUB_SHA": SEED_SHA, "GITHUB_RUN_ID": str(RUN_ID),
            "GITHUB_RUN_ATTEMPT": "1", "ImageOS": "ubuntu24", "ImageVersion": "20261129.29.1",
            "RUNNER_ARCH": "X64", "GITHUB_EVENT_NAME": "pull_request",
            "GITHUB_EVENT_PATH": str(self.tmp / "event.json"), "RUNNER_TEMP": str(self.tmp)})
        self.env.start()
        for k in ("RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "RUSTFLAGS"):
            os.environ.pop(k, None)
        self.patches = [mock.patch.object(wc, "toolchain", lambda: dict(TOOLCHAIN))]
        for p in self.patches:
            p.start()
        (self.tmp / "event.json").write_text(json.dumps({"pull_request": {"base": {"sha": BASE_SHA}}}))
        files = {
            "Cargo.toml": "[workspace]\n", "Cargo.lock": "# lock\n",
            "crates/a/Cargo.toml": "[package]\n", "crates/a/src/lib.rs": "pub fn a() {}\n",
            "crates/a/src/gone.rs": "// deleted later\n", "crates/b/Cargo.toml": "[package]\n",
            "crates/b/src/lib.rs": "pub fn b() {}\n", "tools/run.sh": "#!/bin/sh\n",
        }
        for rel, text in files.items():
            (self.ws / rel).parent.mkdir(parents=True, exist_ok=True)
            (self.ws / rel).write_text(text)
        (self.ws / "tools/run.sh").chmod(0o755)
        (self.ws / ".git").mkdir()
        (self.ws / ".git/HEAD").write_text("ref\n")
        with mock.patch("sys.stdout", new_callable=io.StringIO):
            self.assertEqual(wc.cmd_stamp(self.args(out=str(self.pack))), 0)
        ci = self.ws / "target" / "ci"
        for rel in ("deps/liba.rlib", "deps/b-123.exe", ".fingerprint/a-1/lib-a", "build/a-2/out/gen.rs"):
            (ci / rel).parent.mkdir(parents=True, exist_ok=True)
            (ci / rel).write_bytes(os.urandom(2048))
        (ci / "omgui").write_text("uplifted")
        for rel in ("registry/index/x/config.json", "registry/cache/x/a-1.0.crate", "registry/src/x/a-1.0/lib.rs",
                    "registry/index/x/.package-cache"):
            (self.home / rel).parent.mkdir(parents=True, exist_ok=True)
            (self.home / rel).write_bytes(os.urandom(512))
        with mock.patch("sys.stdout", new_callable=io.StringIO):
            self.assertEqual(wc.cmd_pack(self.args(out=str(self.pack))), 0)
        self.manifest = json.loads((self.pack / wc.MANIFEST).read_text())
        # The consumer: a fresh checkout of a later commit at the same path, empty registry.
        shutil.rmtree(self.ws / "target")
        shutil.rmtree(self.home / "registry")
        self.output = self.tmp / "output"
        os.environ["GITHUB_OUTPUT"] = str(self.output)

    def tearDown(self):
        for p in reversed(self.patches):
            p.stop()
        self.env.stop()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def args(self, **kw):
        base = {"root": str(self.ws), "seed_run": str(RUN_ID), "repo": REPO, "token": "t", "api_url": "x"}
        return type("Args", (), {**base, **kw})()

    def good_run(self) -> dict:
        repo = {"full_name": REPO, "id": 1}
        return {"id": RUN_ID, "run_attempt": 1, "head_sha": SEED_SHA, "head_branch": "main", "event": "push",
                "path": wc.SEED_WORKFLOW, "status": "completed", "conclusion": "success",
                "repository": repo, "head_repository": dict(repo)}

    def serve(self, manifest: dict | None = None, run: dict | None = None, tamper: str = "",
              expired: str = "", extra: dict[str, bytes] | None = None) -> FakeApi:
        manifest = manifest or self.manifest
        members = {"manifest": (wc.MANIFEST, json.dumps(manifest).encode())}
        for p in manifest["parts"]:
            path = self.pack / p["file"]
            members[p["name"]] = (p["file"], path.read_bytes() if path.exists() else (extra or {})[p["name"]])
        artifacts, blobs = [], {}
        for name, (member, data) in members.items():
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w") as zf:
                zf.writestr(member, data)
            blob = buf.getvalue()
            digest = hashlib.sha256(blob).hexdigest()
            if name == tamper:
                blob = blob[:-1] + bytes([blob[-1] ^ 1])
            url = f"https://api/{name}"
            blobs[url] = blob
            artifacts.append({"name": f"warm-seed-{self.os_name}-{name}", "expired": name == expired,
                              "digest": f"sha256:{digest}", "archive_download_url": url,
                              "workflow_run": {"id": RUN_ID}, "size_in_bytes": len(blob)})
        api = FakeApi(run or self.good_run(), artifacts, blobs, {"main": "ahead", BASE_SHA: "ahead"})
        self.patches.append(mock.patch.object(wc, "Api", lambda *a: api))
        self.patches[-1].start()
        return api

    def restore(self) -> dict[str, str]:
        if self.output.exists():
            self.output.unlink()
        with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
            self.assertEqual(wc.cmd_restore(self.args()), 0)
        self.log = out.getvalue()
        return dict(line.split("=", 1) for line in self.output.read_text().splitlines())

    def assert_clean_miss(self, out: dict, why: str):
        self.assertEqual(out["hit"], "false", self.log)
        self.assertIn(why, self.log)
        self.assertFalse((self.ws / "target").exists())
        self.assertFalse((self.ws / ".warm-staging").exists())
        self.assertFalse((self.home / ".warm-staging").exists())
        self.assertFalse((self.home / "registry").exists())


class RestoreTest(Seed):
    def test_hit_rebuilds_exactly_what_changed(self):
        (self.ws / "crates/a/src/lib.rs").write_text("pub fn a() { changed() }\n")
        (self.ws / "crates/a/src/gone.rs").unlink()
        (self.ws / "crates/b/src/new.rs").write_text("// new\n")
        for rel, _ in wc.walk(self.ws):
            wc.set_mtime(self.ws / rel, 2_000_000_000)  # a checkout dates everything "now"
        self.serve()
        out = self.restore()
        self.assertEqual((out["hit"], out["registry"], out["changed"], out["removed"]), ("true", "tar", "2", "1"))
        mtime = lambda rel: (self.ws / rel).stat().st_mtime  # noqa: E731
        for rel in ("Cargo.lock", "crates/b/src/lib.rs", "tools/run.sh", "crates/b/Cargo.toml"):
            self.assertEqual(mtime(rel), wc.T0, rel)
        for rel in ("crates/a/src/lib.rs", "crates/b/src/new.rs", "crates/a/Cargo.toml"):
            self.assertGreater(mtime(rel), mtime("target/ci/deps/liba.rlib"), rel)
        self.assertEqual(mtime("tools"), wc.T0)
        self.assertGreater(mtime("crates/a/src"), wc.T0)  # a deletion stays visible to dir scans
        ci = self.ws / "target/ci"
        self.assertEqual(sorted(p.name for p in ci.iterdir()), [".fingerprint", "build", "deps"])
        self.assertTrue((self.home / "registry/src/x/a-1.0/lib.rs").is_file())
        self.assertFalse((self.home / "registry/index/x/.package-cache").exists())

    def test_mode_change_is_a_change(self):
        (self.ws / "tools/run.sh").chmod(0o644)
        self.serve()
        out = self.restore()
        self.assertEqual((out["hit"], out["changed"]), ("true", "1"))
        self.assertGreater((self.ws / "tools/run.sh").stat().st_mtime, wc.T0)

    def test_digest_mismatch_is_a_clean_miss(self):
        self.serve(tamper="target-02")
        self.assert_clean_miss(self.restore(), "digest")

    def test_corrupt_part_stream_is_a_clean_miss(self):
        m = json.loads(json.dumps(self.manifest))
        next(p for p in m["parts"] if p["name"] == "cargo-home")["sha256"] = "0" * 64
        self.serve(manifest=m)
        self.assert_clean_miss(self.restore(), "cargo-home.tar.zst sha256")

    def test_expired_or_missing_artifacts_miss(self):
        self.serve(expired="target-01")
        self.assert_clean_miss(self.restore(), "expired")
        m = json.loads(json.dumps(self.manifest))
        m["parts"] = [p for p in m["parts"] if p["name"] != "target-03"]
        self.serve(manifest=m)
        api = wc.Api()
        api.artifacts.append({**api.artifacts[0], "name": f"warm-seed-{self.os_name}-target-03"})
        self.assert_clean_miss(self.restore(), "do not match manifest parts")

    def test_untrusted_runs_miss_before_any_download(self):
        cases = {
            "fork": {"head_repository": {"full_name": "evil/repo", "id": 2}},
            "branch": {"head_branch": "feature"},
            "event": {"event": "pull_request"},
            "workflow": {"path": ".github/workflows/ci.yml"},
            "failed": {"conclusion": "failure"},
        }
        for what, change in cases.items():
            with self.subTest(what):
                api = self.serve(run={**self.good_run(), **change})
                self.assert_clean_miss(self.restore(), "untrusted seed run")
                self.assertEqual(api.opened, [])

    def test_seed_not_an_ancestor_of_the_base_misses(self):
        api = self.serve()
        api.compare[BASE_SHA] = "diverged"
        self.assert_clean_miss(self.restore(), "not an ancestor of pull request base")

    def test_job_mismatches_miss(self):
        cases = {
            "toolchain": lambda: mock.patch.object(wc, "toolchain", lambda: {**TOOLCHAIN, "rustc": "rustc 2.0"}),
            "image": lambda: mock.patch.dict(os.environ, {"ImageVersion": "20261206.1"}),
            "env": lambda: mock.patch.dict(os.environ, {"RUSTFLAGS": "-Cdebuginfo=0"}),
            "tool": lambda: mock.patch.object(wc, "tool_digest", lambda: "f" * 64),
            "wrapper": lambda: mock.patch.dict(os.environ, {"RUSTC_WRAPPER": "sccache"}),
        }
        for what, patch in cases.items():
            with self.subTest(what), patch():
                self.serve()
                self.assert_clean_miss(self.restore(), "miss")

    def test_seed_entries_must_be_regular_files_in_build_dirs(self):
        top = self.tmp / "staged"
        (top / "target/ci/deps").mkdir(parents=True)
        (top / "target/ci/deps/x").write_text("x")
        allowed = ("target/ci/deps",)
        self.assertEqual(wc.check_staged(top, allowed)[0], 1)
        os.symlink("/etc/passwd", top / "target/ci/deps/link")
        with self.assertRaisesRegex(wc.Miss, "non-regular"):
            wc.check_staged(top, allowed)
        (top / "target/ci/deps/link").unlink()
        (top / "target/ci/evil").write_text("x")
        with self.assertRaisesRegex(wc.Miss, "unexpected file"):
            wc.check_staged(top, allowed)


class WindowsVolumeTest(Seed):
    """Restore's registry choice with a faked volume (the real one needs a Windows runner)."""

    os_name = "windows"

    def setUp(self):
        super().setUp()
        self.manifest["os"] = "windows"
        self.manifest["parts"].append({"name": "registry-volume", "kind": "volume", "file": "registry-volume.vhdx.zst",
                                       "bytes": 10, "sha256": "0" * 64, "image_bytes": 10, "image_sha256": "0" * 64})
        self.patches.append(mock.patch.object(wc, "WINDOWS", True))
        self.patches[-1].start()

    def fake_volume(self, fail: bool):
        test = self

        class Volume:
            undone = 0

            def __init__(self, work, reg):
                self.reg = reg

            def mount(self, api, art, part, work):
                wc.download(api, art, work / "v.zip")
                if fail:
                    raise wc.Miss("attach: unexpected volume")
                for d in ("index", "cache"):
                    (self.reg / d).mkdir(parents=True)

            def undo(self):
                Volume.undone += 1

        self.patches.append(mock.patch.object(wc, "Volume", Volume))
        self.patches[-1].start()
        return Volume

    def test_mounted_volume_replaces_the_registry_tar(self):
        volume = self.fake_volume(fail=False)
        api = self.serve(extra={"registry-volume": b"vhdx"})
        out = self.restore()
        self.assertEqual((out["hit"], out["registry"]), ("true", "volume"), self.log)
        self.assertNotIn("https://api/cargo-home", api.opened)
        self.assertEqual(volume.undone, 0)

    def test_volume_failure_falls_back_to_the_registry_tar(self):
        volume = self.fake_volume(fail=True)
        api = self.serve(extra={"registry-volume": b"vhdx"})
        out = self.restore()
        self.assertEqual((out["hit"], out["registry"]), ("true", "tar"), self.log)
        self.assertIn("https://api/cargo-home", api.opened)
        self.assertTrue((self.home / "registry/src/x/a-1.0/lib.rs").is_file())
        self.assertGreaterEqual(volume.undone, 1)

    def test_target_miss_detaches_a_mounted_volume(self):
        volume = self.fake_volume(fail=False)
        self.serve(extra={"registry-volume": b"vhdx"}, tamper="target-00")
        out = self.restore()
        self.assertEqual(out["hit"], "false", self.log)
        self.assertGreaterEqual(volume.undone, 1)
        self.assertFalse((self.ws / "target").exists())


class SeedTest(unittest.TestCase):
    def test_partition_is_balanced_and_complete(self):
        with tempfile.TemporaryDirectory() as d:
            files = []
            for i, size in enumerate([5, 1, 1, 1, 9, 2, 2, 3]):
                f = Path(d, f"{i}")
                f.write_bytes(b"x" * size)
                files.append(f)
            parts = wc.partition(files, 4)
            self.assertEqual([f for p in parts for f, _ in p], files)
            self.assertTrue(all(parts))


if __name__ == "__main__":
    if not shutil.which("zstd"):
        sys.exit("zstd is required")
    unittest.main(verbosity=2)
