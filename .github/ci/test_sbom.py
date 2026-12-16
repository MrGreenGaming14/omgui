import base64
import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

import sbom

VERSION = "1.2.3"


def payload_files(platform, version):
    suffix = ".exe" if platform.startswith("windows") else ""
    return {
        "icudtl.dat": b"icudtl",
        "locales/en-US.pak": b"locale",
        "resources.pak": b"resources",
        "resources/app/dist/main.cjs": b"main",
        "resources/app/dist/preload.cjs": b"preload",
        "resources/app/dist/renderer/index.html": b"<html></html>",
        "resources/app/dist/renderer/index.js": b"renderer",
        "resources/app/dist/web/index.html": b"<html></html>",
        "resources/app/dist/web/index.js": b"web",
        "resources/app/native/omgui_app.node": b"native-addon",
        "resources/app/package.json": json.dumps({"name": "omgui", "version": version}).encode(),
        f"omgui{suffix}": b"electron-runtime",
        f"omgui-bridge{suffix}": b"bridge",
        f"omgui-netd{suffix}": b"netd",
        f"omgui-sandbox-stub{suffix}": b"sandbox-stub",
        "resources/app/dist/assets/omp.ico": b"icon",
    }


def make_archive(directory, platform, version=VERSION, extra=None, omit=None):
    files = payload_files(platform, version)
    files.update(extra or {})
    for name in omit or ():
        files.pop(name, None)
    archive = Path(directory) / f"omgui-{platform}.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for name in sorted(files):
            data = files[name]
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    Path(f"{archive}.sha256").write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
    return archive


def sri(algorithm, value):
    digest = hashlib.new(algorithm, value).digest()
    return f"{algorithm}-{base64.b64encode(digest).decode()}"


def package_lock():
    return {
        "lockfileVersion": 3,
        "packages": {
            "": {
                "name": "omgui-desktop",
                "dependencies": {"react": "19.3.1"},
                "devDependencies": {"electron": "45.7.0", "typescript": "5.9.3"},
            },
            "node_modules/react": {
                "version": "19.3.1",
                "resolved": "https://registry.npmjs.org/react/-/react-19.3.1.tgz",
                "integrity": sri("sha512", b"react"),
            },
            "node_modules/scheduler": {
                "version": "0.27.0",
                "integrity": sri("sha512", b"scheduler"),
            },
            "node_modules/electron": {
                "version": "45.7.0",
                "dev": True,
                "integrity": sri("sha512", b"electron"),
            },
            "node_modules/typescript": {"version": "5.9.3", "dev": True},
            "node_modules/esbuild": {"version": "0.28.2", "dev": True},
            "node_modules/@types/react": {"version": "19.3.3", "devOptional": True},
        },
    }


def cargo_metadata(version):
    packages = [
        {"id": "omgui-app-node", "name": "omgui-app-node", "version": version, "source": None},
        {"id": "omgui-mcp", "name": "omgui-mcp", "version": version, "source": None},
        {"id": "omgui-sandbox-stub", "name": "omgui-sandbox-stub", "version": version, "source": None},
        {"id": "serde", "name": "serde", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "shared", "name": "shared", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "build-helper", "name": "build-helper", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "nested-build", "name": "nested-build", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "dev-helper", "name": "dev-helper", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "nested-dev", "name": "nested-dev", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "windows-crate", "name": "windows-crate", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
        {"id": "unix-crate", "name": "unix-crate", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index"},
    ]
    nodes = [
        {
            "id": "omgui-app-node",
            "deps": [
                {"pkg": "serde", "dep_kinds": [{"kind": None, "target": None}]},
                {"pkg": "build-helper", "dep_kinds": [{"kind": "build", "target": None}]},
                {"pkg": "dev-helper", "dep_kinds": [{"kind": "dev", "target": None}]},
                {"pkg": "windows-crate", "dep_kinds": [{"kind": None, "target": 'cfg(windows)'}]},
                {"pkg": "unix-crate", "dep_kinds": [{"kind": None, "target": 'cfg(unix)'}]},
            ],
        },
        {"id": "omgui-mcp", "deps": [{"pkg": "shared", "dep_kinds": [{"kind": None, "target": None}]}]},
        {"id": "omgui-sandbox-stub", "deps": []},
        {"id": "serde", "deps": []},
        {"id": "shared", "deps": []},
        {"id": "build-helper", "deps": [{"pkg": "nested-build", "dep_kinds": [{"kind": None, "target": None}]}]},
        {"id": "nested-build", "deps": []},
        {"id": "dev-helper", "deps": [{"pkg": "nested-dev", "dep_kinds": [{"kind": None, "target": None}]}]},
        {"id": "nested-dev", "deps": []},
        {"id": "windows-crate", "deps": []},
        {"id": "unix-crate", "deps": []},
    ]
    return {"packages": packages, "resolve": {"nodes": nodes}}


def cargo_lock():
    entries = [
        ("serde", "1.0.0"),
        ("shared", "1.0.0"),
        ("build-helper", "1.0.0"),
        ("nested-build", "1.0.0"),
        ("dev-helper", "1.0.0"),
        ("nested-dev", "1.0.0"),
        ("windows-crate", "1.0.0"),
        ("unix-crate", "1.0.0"),
    ]
    return {"package": [{"name": name, "version": version, "checksum": "a" * 64} for name, version in entries]}


def go_build_info(platform):
    goos = "windows" if platform.startswith("windows") else "linux"
    return (
        "binary: go1.27.5\n"
        "\tpath\tgithub.com/MrGreenGaming14/omp-gui/netd\n"
        "\tmod\tgithub.com/MrGreenGaming14/omp-gui/netd\t(devel)\t\n"
        "\tdep\tgolang.org/x/crypto\tv0.61.0\th1:crypto\n"
        "\tdep\tgithub.com/Microsoft/go-winio\tv0.6.2\th1:winio\n"
        f"\tbuild\tGOOS={goos}\n"
        "\tbuild\tGOARCH=amd64\n"
    )


class SbomTests(unittest.TestCase):
    def setUp(self):
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.tmp = Path(self._temporary.name)

    def build(self, platform="linux-x64", version=VERSION, extra=None, omit=None, **overrides):
        archive = make_archive(self.tmp, platform, version, extra, omit)
        arguments = {
            "repo": self.tmp,
            "platform": platform,
            "archive": archive,
            "expected_version": version,
            "go_build_info": go_build_info(platform),
            "cargo_metadata": cargo_metadata(version),
            "package_lock": package_lock(),
            "cargo_lock": cargo_lock(),
            "env": {},
            "timestamp": "2026-01-01T00:00:00Z",
        }
        arguments.update(overrides)
        return archive, sbom.generate_sbom(**arguments)

    def write_sbom(self, archive, document):
        path = Path(f"{archive}.sbom.json")
        path.write_text(json.dumps(document), encoding="utf-8")
        return path

    def test_inventory_includes_only_shipped_runtime_rust_go_npm_and_packaged_files(self):
        for platform in ("linux-x64", "windows-x64"):
            with self.subTest(platform=platform):
                archive, document = self.build(platform)
                digest = sbom.digest_file(archive)
                properties = {item["name"]: item["value"] for item in document["metadata"]["properties"]}
                self.assertEqual(document["bomFormat"], "CycloneDX")
                self.assertEqual(properties["omgui:platform"], platform)
                self.assertEqual(properties["omgui:archive:filename"], archive.name)
                self.assertEqual(properties["omgui:archive:sha256"], digest)
                self.assertEqual(properties["omgui:go:version"], "go1.27.5")
                self.assertEqual(document["metadata"]["component"]["hashes"], [{"alg": "SHA-256", "content": digest}])
                components = {item["name"]: item for item in document["components"]}
                suffix = ".exe" if platform.startswith("windows") else ""
                files = sbom.inspect_archive(archive)
                self.assertEqual(components["electron"]["version"], "45.7.0")
                self.assertEqual(components["electron"]["hashes"][0]["content"], files[f"omgui{suffix}"]["sha256"])
                self.assertIn("react", components)
                self.assertIn("scheduler", components)
                self.assertNotIn("typescript", components)
                self.assertNotIn("esbuild", components)
                self.assertNotIn("@types/react", components)
                self.assertIn("serde", components)
                self.assertIn("shared", components)
                self.assertEqual(components["omgui-app-node"]["hashes"][0]["content"], files["resources/app/native/omgui_app.node"]["sha256"])
                self.assertEqual(components["omgui-mcp"]["hashes"][0]["content"], files[f"omgui-bridge{suffix}"]["sha256"])
                self.assertEqual(components["omgui-sandbox-stub"]["hashes"][0]["content"], files[f"omgui-sandbox-stub{suffix}"]["sha256"])
                for excluded in ("build-helper", "nested-build", "dev-helper", "nested-dev"):
                    self.assertNotIn(excluded, components)
                if platform == "linux-x64":
                    self.assertIn("unix-crate", components)
                    self.assertNotIn("windows-crate", components)
                else:
                    self.assertIn("windows-crate", components)
                    self.assertNotIn("unix-crate", components)
                self.assertIn("golang.org/x/crypto", components)
                self.assertEqual(components["go"]["version"], "1.27.5")
                self.assertEqual(components["resources/app/dist/assets/omp.ico"]["hashes"][0]["content"], files["resources/app/dist/assets/omp.ico"]["sha256"])
                self.assertEqual(json.loads(properties["omgui:excluded:rust-build"]), ["build-helper@1.0.0", "nested-build@1.0.0"])
                self.assertEqual(json.loads(properties["omgui:excluded:rust-dev"]), ["dev-helper@1.0.0", "nested-dev@1.0.0"])
                self.assertEqual(json.loads(properties["omgui:excluded:npm-dev"]), ["@types/react@19.3.3", "esbuild@0.28.2", "typescript@5.9.3"])

    def test_verify_accepts_generated_sbom_and_rejects_tampered_bindings(self):
        archive, document = self.build(env={"GITHUB_RUN_ID": "7", "GITHUB_RUN_ATTEMPT": "2"})
        path = self.write_sbom(archive, document)
        result = sbom.verify_sbom(
            archive, path, platform="linux-x64", expected_version=VERSION,
            expected_run_id="7", expected_run_attempt="2",
        )
        self.assertEqual(result["archive_sha256"], sbom.digest_file(archive))
        disagreeing_digest = json.loads(json.dumps(document))
        for item in disagreeing_digest["metadata"]["properties"]:
            if item["name"] == "omgui:archive:sha256":
                item["value"] = "0" * 64
        bad_disagreement = self.write_sbom(archive, disagreeing_digest)
        with self.assertRaisesRegex(ValueError, "properties disagree"):
            sbom.verify_sbom(
                archive, bad_disagreement, platform="linux-x64",
                expected_run_id="7", expected_run_attempt="2",
            )
        tampered_digest = json.loads(json.dumps(document))
        for item in tampered_digest["metadata"]["properties"]:
            if item["name"] == "omgui:archive:sha256":
                item["value"] = "0" * 64
        for item in tampered_digest["metadata"]["component"]["properties"]:
            if item["name"] == "omgui:archive:sha256":
                item["value"] = "0" * 64
        bad_digest = self.write_sbom(archive, tampered_digest)
        with self.assertRaisesRegex(ValueError, "archive digest does not match"):
            sbom.verify_sbom(
                archive, bad_digest, platform="linux-x64",
                expected_run_id="7", expected_run_attempt="2",
            )
        tampered_hash = json.loads(json.dumps(document))
        for item in tampered_hash["components"]:
            if item["name"] == "resources/app/dist/assets/omp.ico":
                item["hashes"][0]["content"] = "0" * 64
        bad_hash = self.write_sbom(archive, tampered_hash)
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            sbom.verify_sbom(
                archive, bad_hash, platform="linux-x64",
                expected_run_id="7", expected_run_attempt="2",
            )
        missing_component = json.loads(json.dumps(document))
        missing_component["components"] = [
            item for item in missing_component["components"] if item["name"] != "resources/app/dist/assets/omp.ico"
        ]
        bad_inventory = self.write_sbom(archive, missing_component)
        with self.assertRaisesRegex(ValueError, "inventory mismatch"):
            sbom.verify_sbom(
                archive, bad_inventory, platform="linux-x64",
                expected_run_id="7", expected_run_attempt="2",
            )

    def test_verify_rejects_wrong_platform_version_and_sidecar(self):
        archive, document = self.build(env={"GITHUB_RUN_ID": "7", "GITHUB_RUN_ATTEMPT": "2"})
        path = self.write_sbom(archive, document)
        with self.assertRaisesRegex(ValueError, "platform"):
            sbom.verify_sbom(
                archive, path, platform="windows-x64",
                expected_run_id="7", expected_run_attempt="2",
            )
        with self.assertRaisesRegex(ValueError, "version"):
            sbom.verify_sbom(
                archive, path, expected_version="9.9.9",
                expected_run_id="7", expected_run_attempt="2",
            )
        Path(f"{archive}.sha256").write_text(f"{'0' * 64}  {archive.name}\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "sidecar digest mismatch"):
            sbom.verify_sbom(
                archive, path, platform="linux-x64",
                expected_run_id="7", expected_run_attempt="2",
            )
        Path(f"{archive}.sha256").write_text(f"{sbom.digest_file(archive)}  {archive.name}\n", encoding="utf-8")
        sbom.verify_sbom(archive, path, platform="linux-x64", expected_run_id="7", expected_run_attempt="2")
        with self.assertRaisesRegex(ValueError, "run-attempt"):
            sbom.verify_sbom(archive, path, platform="linux-x64", expected_run_id="7", expected_run_attempt="3")
        with self.assertRaisesRegex(ValueError, "run-id.*required"):
            sbom.verify_sbom(archive, path, platform="linux-x64", expected_run_attempt="2")
        with self.assertRaisesRegex(ValueError, "run-attempt.*required"):
            sbom.verify_sbom(archive, path, platform="linux-x64", expected_run_id="7")
        archive, document = self.build(env={"GITHUB_RUN_ID": "7"})
        path = self.write_sbom(archive, document)
        with self.assertRaisesRegex(ValueError, "run-attempt.*missing"):
            sbom.verify_sbom(archive, path, platform="linux-x64", expected_run_id="7", expected_run_attempt="2")

    def test_generate_rejects_incomplete_or_wrong_platform_payload(self):
        with self.assertRaisesRegex(ValueError, "missing required release files"):
            self.build(omit=["omgui-netd"])
        with self.assertRaisesRegex(ValueError, "default_app.asar"):
            self.build(extra={"resources/default_app.asar": b"legacy"})
        archive = make_archive(self.tmp, "linux-x64", VERSION)
        with self.assertRaisesRegex(ValueError, "does not match expected"):
            sbom.generate_sbom(
                self.tmp,
                "linux-x64",
                archive,
                expected_version="9.9.9",
                go_build_info=go_build_info("linux-x64"),
                cargo_metadata=cargo_metadata(VERSION),
                package_lock=package_lock(),
                cargo_lock=cargo_lock(),
                env={},
            )
        with self.assertRaisesRegex(ValueError, "GOOS"):
            self.build(go_build_info=go_build_info("windows-x64"))

    def test_cfg_matching_handles_target_expressions(self):
        linux = sbom.PLATFORMS["linux-x64"]["cfg"]
        windows = sbom.PLATFORMS["windows-x64"]["cfg"]
        self.assertTrue(sbom.cfg_matches('cfg(all(unix, target_arch = "x86_64"))', linux))
        self.assertFalse(sbom.cfg_matches('cfg(all(unix, target_arch = "x86_64"))', windows))
        self.assertTrue(sbom.cfg_matches('cfg(not(windows))', linux))
        self.assertTrue(sbom.cfg_matches('cfg(any(target_os = "windows", target_env = "msvc"))', windows))


class ReleaseWorkflowTests(unittest.TestCase):
    def test_release_restricts_lifecycle_runs_prepares_xvfb_and_ships_sboms(self):
        root = Path(__file__).resolve().parents[2]
        release = (root / ".github/workflows/release.yml").read_text(encoding="utf-8")
        nightly = (root / ".github/workflows/nightly.yml").read_text(encoding="utf-8")
        attempt = (root / ".github/ci/check-release-attempt.sh").read_text(encoding="utf-8")
        self.assertIn("npm ci --ignore-scripts", release)
        self.assertIn("npm run postinstall", release)
        self.assertNotIn("run: npm ci\n", release)
        self.assertIn("xvfb", release)
        self.assertIn("xvfb-run", release)
        self.assertIn(".github/ci/sbom.py generate", release)
        self.assertIn("target/release/omgui-${{ matrix.os }}-x64.tar.gz.sbom.json", release)
        self.assertIn("sbom.py", attempt)
        self.assertIn('"$sbom_script" verify', attempt)
        self.assertIn("sbom-path: dist/omgui-linux-x64.tar.gz.sbom.json", nightly)
        self.assertIn("sbom-path: dist/omgui-windows-x64.tar.gz.sbom.json", nightly)
        self.assertIn("--predicate-type https://cyclonedx.org/bom", nightly)
        self.assertIn("--signer-workflow \"$GH_REPO/.github/workflows/nightly.yml\"", nightly)
        self.assertNotIn("dist/omgui-*.tar.gz.sbom.json", nightly)
        self.assertNotIn("dist/omgui-*.tar.gz.sbom.json.sigstore.json", nightly)
        self.assertEqual(
            nightly.count("dist/omgui-linux-x64.tar.gz.sbom.json"),
            1,
        )
        self.assertEqual(
            nightly.count("dist/omgui-windows-x64.tar.gz.sbom.json"),
            1,
        )
