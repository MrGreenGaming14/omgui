#!/usr/bin/env python3
"""Generate and verify CycloneDX SBOMs for packaged OMGUI release archives."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from datetime import datetime, timezone
from urllib.parse import quote
import uuid

ROOT = Path(__file__).resolve().parents[2]
PLATFORMS = {
    "linux-x64": {
        "suffix": "",
        "goos": "linux",
        "goarch": "amd64",
        "cfg": {
            "target_os": "linux",
            "target_arch": "x86_64",
            "target_family": "unix",
            "target_env": "gnu",
            "target_vendor": "unknown",
            "target_pointer_width": "64",
            "target_endian": "little",
            "unix": True,
            "windows": False,
        },
    },
    "windows-x64": {
        "suffix": ".exe",
        "goos": "windows",
        "goarch": "amd64",
        "cfg": {
            "target_os": "windows",
            "target_arch": "x86_64",
            "target_family": "windows",
            "target_env": "msvc",
            "target_vendor": "pc",
            "target_pointer_width": "64",
            "target_endian": "little",
            "unix": False,
            "windows": True,
        },
    },
}
RUST_ROOTS = ("omgui-app-node", "omgui-mcp", "omgui-sandbox-stub")
REQUIRED_PAYLOAD = (
    "icudtl.dat",
    "locales/en-US.pak",
    "resources.pak",
    "resources/app/dist/main.cjs",
    "resources/app/dist/preload.cjs",
    "resources/app/dist/renderer/index.html",
    "resources/app/dist/renderer/index.js",
    "resources/app/dist/web/index.html",
    "resources/app/dist/web/index.js",
    "resources/app/native/omgui_app.node",
    "resources/app/package.json",
)


def digest_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def normalize_member(name):
    raw = name.replace("\\", "/")
    if raw.startswith("/") or re.match(r"^[A-Za-z]:", raw):
        raise ValueError(f"Unsafe archive member path: {name!r}")
    while raw.startswith("./"):
        raw = raw[2:]
    parts = [part for part in raw.split("/") if part not in ("", ".")]
    if not parts or any(part == ".." for part in parts):
        raise ValueError(f"Unsafe archive member path: {name!r}")
    return "/".join(parts)


def inspect_archive(archive):
    files = {}
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar.getmembers():
            path = normalize_member(member.name)
            if path in files:
                raise ValueError(f"Duplicate archive member: {path}")
            if member.isdir():
                continue
            if member.isfile():
                stream = tar.extractfile(member)
                if stream is None:
                    raise ValueError(f"Archive member is unreadable: {path}")
                digest = hashlib.sha256()
                size = 0
                while True:
                    chunk = stream.read(1024 * 1024)
                    if not chunk:
                        break
                    digest.update(chunk)
                    size += len(chunk)
                files[path] = {"kind": "file", "size": size, "sha256": digest.hexdigest()}
            elif member.issym() or member.islnk():
                files[path] = {"kind": "link", "link": member.linkname}
            else:
                raise ValueError(f"Unsupported archive member type: {path}")
    return files


def read_archive_bytes(archive, target):
    wanted = normalize_member(target)
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar.getmembers():
            if normalize_member(member.name) != wanted:
                continue
            if not member.isfile():
                raise ValueError(f"Archive member is not a file: {wanted}")
            stream = tar.extractfile(member)
            if stream is None:
                raise ValueError(f"Archive member is unreadable: {wanted}")
            return stream.read()
    raise ValueError(f"Archive member is missing: {wanted}")


def extract_archive_member(archive, target, destination):
    wanted = normalize_member(target)
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar.getmembers():
            if normalize_member(member.name) != wanted:
                continue
            if not member.isfile():
                raise ValueError(f"Archive member is not a file: {wanted}")
            stream = tar.extractfile(member)
            if stream is None:
                raise ValueError(f"Archive member is unreadable: {wanted}")
            with open(destination, "wb") as handle:
                while True:
                    chunk = stream.read(1024 * 1024)
                    if not chunk:
                        break
                    handle.write(chunk)
            return
    raise ValueError(f"Archive member is missing: {wanted}")


def _cfg_tokens(expression):
    return re.findall(r'\(|\)|,|=|"[^"]*"|[A-Za-z_][A-Za-z0-9_]*', expression)


def cfg_matches(expression, cfg):
    if not expression:
        return True
    text = expression.strip()
    if text.startswith("cfg(") and text.endswith(")"):
        text = text[4:-1]
    tokens = _cfg_tokens(text)
    position = 0

    def parse_expr():
        nonlocal position
        if position >= len(tokens):
            raise ValueError("unexpected end of cfg expression")
        token = tokens[position]
        position += 1
        if token == "(":
            value = parse_expr()
            if position >= len(tokens) or tokens[position] != ")":
                raise ValueError("missing closing parenthesis")
            position += 1
            return value
        if token in ("all", "any", "not"):
            if position >= len(tokens) or tokens[position] != "(":
                raise ValueError("missing cfg operator parenthesis")
            position += 1
            args = []
            if position < len(tokens) and tokens[position] != ")":
                while True:
                    args.append(parse_expr())
                    if position < len(tokens) and tokens[position] == ",":
                        position += 1
                        continue
                    break
            if position >= len(tokens) or tokens[position] != ")":
                raise ValueError("missing cfg operator closing parenthesis")
            position += 1
            if token == "all":
                return all(args)
            if token == "any":
                return any(args)
            return len(args) == 1 and not args[0]
        if token.startswith('"') and token.endswith('"'):
            return token[1:-1]
        if position < len(tokens) and tokens[position] == "=":
            position += 1
            expected = parse_expr()
            if not isinstance(expected, str):
                return False
            actual = cfg.get(token)
            if isinstance(actual, bool):
                return actual == (expected.lower() == "true")
            return str(actual).lower() == expected.lower() if actual is not None else False
        actual = cfg.get(token)
        return actual if isinstance(actual, bool) else False

    try:
        value = parse_expr()
        if position != len(tokens):
            return True
        return bool(value)
    except ValueError:
        return True


def target_matches(target, cfg):
    return True if not target else cfg_matches(target, cfg)


def node_deps(node):
    if "deps" in node:
        return node.get("deps") or []
    return [{"pkg": package, "dep_kinds": [{"kind": None, "target": None}]} for package in node.get("dependencies", [])]


def dep_kinds(dep):
    kinds = dep.get("dep_kinds")
    return kinds if kinds else [{"kind": None, "target": None}]


def load_cargo_metadata(repo):
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=repo,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if result.returncode != 0:
        raise RuntimeError(f"cargo metadata failed: {result.stderr.strip()}")
    return json.loads(result.stdout)


def parse_go_build_info(text):
    lines = text.splitlines()
    if not lines:
        raise ValueError("empty Go build info")
    versions = re.findall(r"\b(go[0-9][^\s]*)\b", lines[0])
    if not versions:
        raise ValueError(f"Could not parse Go version from build info: {lines[0]!r}")
    go_version = versions[-1]
    main_path = None
    deps = []
    settings = {}
    for raw in lines[1:]:
        line = raw.lstrip("\t")
        if not line.strip():
            continue
        fields = line.split("\t")
        kind = fields[0].strip()
        if kind == "path" and len(fields) >= 2:
            main_path = fields[1].strip()
        elif kind == "mod" and len(fields) >= 2:
            if not main_path:
                main_path = fields[1].strip()
        elif kind == "dep" and len(fields) >= 3:
            dep = {"module": fields[1].strip(), "version": fields[2].strip()}
            extras = [field.strip() for field in fields[3:] if field.strip()]
            if extras:
                dep["sum"] = extras[0]
            deps.append(dep)
        elif kind == "=>" and deps:
            replacement = " ".join(field.strip() for field in fields[1:] if field.strip())
            if replacement:
                deps[-1]["replacement"] = replacement
        elif kind == "build" and len(fields) >= 2:
            setting = fields[1].strip()
            if "=" in setting:
                key, value = setting.split("=", 1)
                settings[key] = value
    return {"go_version": go_version, "main_path": main_path, "deps": deps, "settings": settings}


def go_version_m(archive, platform):
    suffix = PLATFORMS[platform]["suffix"]
    descriptor, path = tempfile.mkstemp(prefix="omgui-netd-")
    os.close(descriptor)
    try:
        extract_archive_member(archive, f"omgui-netd{suffix}", path)
        result = subprocess.run(
            ["go", "version", "-m", path],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        if result.returncode != 0:
            raise RuntimeError(f"go version -m failed: {result.stderr.strip()}")
        return result.stdout
    finally:
        try:
            os.unlink(path)
        except OSError:
            pass


def npm_purl(name, version):
    if name.startswith("@") and "/" in name:
        scope, package = name[1:].split("/", 1)
        return f"pkg:npm/%40{quote(scope, safe='')}/{quote(package, safe='')}@{quote(version, safe='.+-_~')}"
    return f"pkg:npm/{quote(name, safe='')}@{quote(version, safe='.+-_~')}"


def cargo_purl(name, version):
    return f"pkg:cargo/{quote(name, safe='')}@{quote(version, safe='.+-_~')}"


def golang_purl(module, version):
    return f"pkg:golang/{quote(module, safe='/')}@{quote(version, safe='.+-_~')}"


def integrity_hashes(integrity):
    hashes = []
    algorithms = {"sha512": "SHA-512", "sha384": "SHA-384", "sha256": "SHA-256", "sha1": "SHA-1"}
    for item in (integrity or "").split():
        if "-" not in item:
            continue
        algorithm, encoded = item.split("-", 1)
        mapped = algorithms.get(algorithm.lower())
        if not mapped:
            continue
        try:
            content = base64.b64decode(encoded, validate=True).hex()
        except ValueError:
            continue
        hashes.append({"alg": mapped, "content": content})
    return hashes


def unique_ref(refs, ref):
    candidate = ref
    index = 2
    while candidate in refs:
        candidate = f"{ref}#{index}"
        index += 1
    refs.add(candidate)
    return candidate


def property_map(properties, context):
    if properties is None:
        return {}
    if not isinstance(properties, list):
        raise ValueError(f"{context}: properties must be a list")
    result = {}
    for item in properties:
        if not isinstance(item, dict) or not isinstance(item.get("name"), str) or not isinstance(item.get("value"), str):
            raise ValueError(f"{context}: invalid property entry")
        result[item["name"]] = item["value"]
    return result


def npm_components(lock, artifact_hashes, suffix, refs):
    packages = lock.get("packages")
    if not isinstance(packages, dict):
        raise ValueError("package-lock.json is missing packages")
    electron = packages.get("node_modules/electron")
    if not isinstance(electron, dict) or not electron.get("version"):
        raise ValueError("package-lock.json is missing the Electron runtime")
    electron_version = electron["version"]
    executable = f"omgui{suffix}"
    if executable not in artifact_hashes:
        raise ValueError(f"Packaged Electron runtime is missing: {executable}")
    components = []
    electron_properties = [
        {"name": "omgui:ecosystem", "value": "npm"},
        {"name": "omgui:role", "value": "runtime"},
        {"name": "omgui:path", "value": executable},
    ]
    if electron.get("integrity"):
        electron_properties.append({"name": "omgui:npm:integrity", "value": electron["integrity"]})
    components.append({
        "type": "framework",
        "bom-ref": unique_ref(refs, f"runtime:electron@{electron_version}"),
        "name": "electron",
        "version": electron_version,
        "scope": "required",
        "purl": npm_purl("electron", electron_version),
        "hashes": [{"alg": "SHA-256", "content": artifact_hashes[executable]}],
        "properties": electron_properties,
    })
    excluded = []
    for key in sorted(packages):
        if not key.startswith("node_modules/"):
            continue
        package = packages[key]
        if not isinstance(package, dict):
            continue
        if key == "node_modules/electron":
            continue
        name = package.get("name") or key.rsplit("node_modules/", 1)[-1]
        version = package.get("version")
        if not version:
            continue
        if package.get("dev") or package.get("devOptional"):
            excluded.append(f"{name}@{version}")
            continue
        if package.get("link"):
            continue
        properties = [
            {"name": "omgui:ecosystem", "value": "npm"},
            {"name": "omgui:role", "value": "bundled"},
        ]
        if package.get("resolved"):
            properties.append({"name": "omgui:npm:resolved", "value": package["resolved"]})
        if package.get("integrity"):
            properties.append({"name": "omgui:npm:integrity", "value": package["integrity"]})
        component = {
            "type": "library",
            "bom-ref": unique_ref(refs, f"npm:{name}@{version}"),
            "name": name,
            "version": version,
            "scope": "required",
            "purl": npm_purl(name, version),
            "properties": properties,
        }
        hashes = integrity_hashes(package.get("integrity"))
        if hashes:
            component["hashes"] = hashes
        components.append(component)
    return components, sorted(set(excluded))


def rust_components(metadata, checksums, platform, artifact_hashes, suffix, refs, app_version):
    cfg = PLATFORMS[platform]["cfg"]
    packages = {package["id"]: package for package in metadata.get("packages", [])}
    if not packages:
        raise ValueError("cargo metadata contains no packages")
    roots = []
    for name in RUST_ROOTS:
        matches = [package for package in packages.values() if package.get("name") == name]
        if len(matches) != 1:
            raise ValueError(f"cargo metadata must contain exactly one {name} package")
        roots.append(matches[0]["id"])
    for root in roots:
        if packages[root].get("version") != app_version:
            raise ValueError(f"Rust package {packages[root]['name']} version does not match release {app_version}")
    nodes = {node["id"]: node for node in metadata.get("resolve", {}).get("nodes", [])}
    normal = set()
    stack = list(roots)
    while stack:
        package_id = stack.pop()
        if package_id in normal:
            continue
        if package_id not in packages:
            raise ValueError(f"cargo metadata is missing package {package_id}")
        normal.add(package_id)
        node = nodes.get(package_id)
        if not node:
            continue
        for dep in node_deps(node):
            for kind in dep_kinds(dep):
                if kind.get("kind") in (None, "normal") and target_matches(kind.get("target"), cfg):
                    if dep["pkg"] not in normal:
                        stack.append(dep["pkg"])

    def reachable(seeds, blocked):
        seen = set()
        pending = list(seeds)
        while pending:
            package_id = pending.pop()
            if package_id in seen or package_id in blocked or package_id not in packages:
                continue
            seen.add(package_id)
            node = nodes.get(package_id)
            if not node:
                continue
            for dep in node_deps(node):
                if any(target_matches(kind.get("target"), cfg) for kind in dep_kinds(dep)):
                    pending.append(dep["pkg"])
        return seen

    build_seeds = set()
    dev_seeds = set()
    for package_id in normal:
        node = nodes.get(package_id)
        if not node:
            continue
        for dep in node_deps(node):
            if dep["pkg"] in normal:
                continue
            for kind in dep_kinds(dep):
                if not target_matches(kind.get("target"), cfg):
                    continue
                if kind.get("kind") == "build":
                    build_seeds.add(dep["pkg"])
                elif kind.get("kind") == "dev":
                    dev_seeds.add(dep["pkg"])
    build_only = reachable(build_seeds, normal)
    dev_only = reachable(dev_seeds, normal | build_only)

    artifacts = {
        "omgui-app-node": "resources/app/native/omgui_app.node",
        "omgui-mcp": f"omgui-bridge{suffix}",
        "omgui-sandbox-stub": f"omgui-sandbox-stub{suffix}",
    }
    components = []
    for package_id in sorted(normal, key=lambda item: (packages[item].get("name", ""), packages[item].get("version", ""), item)):
        package = packages[package_id]
        name = package["name"]
        version = package["version"]
        properties = [
            {"name": "omgui:ecosystem", "value": "rust"},
            {"name": "omgui:role", "value": "shipped"},
        ]
        if package.get("source") is None:
            properties.append({"name": "omgui:workspace", "value": "true"})
        component = {
            "type": "library",
            "bom-ref": unique_ref(refs, f"cargo:{name}@{version}"),
            "name": name,
            "version": version,
            "scope": "required",
            "purl": cargo_purl(name, version),
            "properties": properties,
        }
        artifact = artifacts.get(name)
        if artifact:
            if artifact not in artifact_hashes:
                raise ValueError(f"Packaged Rust artifact is missing: {artifact}")
            component["hashes"] = [{"alg": "SHA-256", "content": artifact_hashes[artifact]}]
            properties.append({"name": "omgui:artifact", "value": artifact})
        else:
            checksum = checksums.get((name, version))
            if checksum:
                component["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        components.append(component)

    def describe(ids):
        names = []
        for package_id in ids:
            package = packages.get(package_id)
            if package:
                names.append(f"{package['name']}@{package['version']}")
        return sorted(set(names))

    return components, describe(build_only), describe(dev_only)


def go_components(build_info, platform, refs):
    settings = build_info["settings"]
    config = PLATFORMS[platform]
    if "GOOS" in settings and settings["GOOS"] != config["goos"]:
        raise ValueError(f"Go binary GOOS {settings['GOOS']} does not match {platform}")
    if "GOARCH" in settings and settings["GOARCH"] != config["goarch"]:
        raise ValueError(f"Go binary GOARCH {settings['GOARCH']} does not match {platform}")
    raw_version = build_info["go_version"]
    version = raw_version[2:] if raw_version.startswith("go") else raw_version
    components = [{
        "type": "framework",
        "bom-ref": unique_ref(refs, f"runtime:go@{version}"),
        "name": "go",
        "version": version,
        "scope": "required",
        "purl": f"pkg:generic/go@{quote(version, safe='.+-_~')}",
        "properties": [
            {"name": "omgui:ecosystem", "value": "go"},
            {"name": "omgui:role", "value": "runtime"},
            {"name": "omgui:go:version", "value": raw_version},
        ],
    }]
    for dep in build_info["deps"]:
        module = dep["module"]
        dep_version = dep["version"]
        properties = [
            {"name": "omgui:ecosystem", "value": "go"},
            {"name": "omgui:role", "value": "shipped"},
            {"name": "omgui:go:module", "value": module},
        ]
        if dep.get("sum"):
            properties.append({"name": "omgui:go:sum", "value": dep["sum"]})
        if dep.get("replacement"):
            properties.append({"name": "omgui:go:replacement", "value": dep["replacement"]})
        components.append({
            "type": "library",
            "bom-ref": unique_ref(refs, f"golang:{module}@{dep_version}"),
            "name": module,
            "version": dep_version,
            "scope": "required",
            "purl": golang_purl(module, dep_version),
            "properties": properties,
        })
    return components


def file_components(files, refs):
    components = []
    for path in sorted(files):
        info = files[path]
        properties = [
            {"name": "omgui:packaged-file", "value": "true"},
            {"name": "omgui:ecosystem", "value": "packaged"},
            {"name": "omgui:role", "value": "packaged-file"},
        ]
        component = {
            "type": "file",
            "bom-ref": unique_ref(refs, f"file:{path}"),
            "name": path,
            "scope": "required",
            "properties": properties,
        }
        if info["kind"] == "file":
            properties.append({"name": "omgui:size", "value": str(info["size"])})
            component["hashes"] = [{"alg": "SHA-256", "content": info["sha256"]}]
        else:
            properties.append({"name": "omgui:link-target", "value": info["link"]})
        components.append(component)
    return components


def generate_sbom(repo, platform, archive, expected_version=None, go_build_info=None, cargo_metadata=None,
                  package_lock=None, cargo_lock=None, env=None, timestamp=None):
    if platform not in PLATFORMS:
        raise ValueError(f"Unsupported platform: {platform}")
    repo = Path(repo)
    archive = Path(archive)
    if not archive.is_file():
        raise ValueError(f"Archive does not exist: {archive}")
    config = PLATFORMS[platform]
    suffix = config["suffix"]
    files = inspect_archive(archive)
    required = list(REQUIRED_PAYLOAD) + [
        f"omgui{suffix}",
        f"omgui-bridge{suffix}",
        f"omgui-netd{suffix}",
        f"omgui-sandbox-stub{suffix}",
    ]
    missing = sorted(name for name in required if name not in files or files[name]["kind"] != "file")
    if missing:
        raise ValueError(f"Archive is missing required release files: {', '.join(missing)}")
    if "resources/default_app.asar" in files:
        raise ValueError("Archive still contains resources/default_app.asar")
    package = json.loads(read_archive_bytes(archive, "resources/app/package.json").decode("utf-8"))
    version = package.get("version")
    if package.get("name") != "omgui" or not isinstance(version, str) or not version:
        raise ValueError("Archive resources/app/package.json is not a valid OMGUI manifest")
    if expected_version and expected_version != version:
        raise ValueError(f"Archive version {version} does not match expected {expected_version}")
    if go_build_info is None:
        go_build_info = go_version_m(archive, platform)
    build_info = parse_go_build_info(go_build_info)
    if not build_info["deps"]:
        raise ValueError("Go build info contains no shipped dependencies")
    if cargo_metadata is None:
        cargo_metadata = load_cargo_metadata(repo)
    if package_lock is None:
        package_lock = json.loads((repo / "desktop" / "package-lock.json").read_text(encoding="utf-8"))
    if cargo_lock is None:
        cargo_lock = tomllib.loads((repo / "Cargo.lock").read_text(encoding="utf-8"))
    checksums = {
        (entry.get("name"), entry.get("version")): entry["checksum"]
        for entry in cargo_lock.get("package", [])
        if entry.get("checksum")
    }
    archive_digest = digest_file(archive)
    artifact_hashes = {
        path: info["sha256"]
        for path, info in files.items()
        if info["kind"] == "file"
    }
    refs = set()
    electron_and_npm, npm_excluded = npm_components(package_lock, artifact_hashes, suffix, refs)
    rust, rust_build_only, rust_dev_only = rust_components(
        cargo_metadata, checksums, platform, artifact_hashes, suffix, refs, version
    )
    go = go_components(build_info, platform, refs)
    packaged = file_components(files, refs)
    components = electron_and_npm + rust + go + packaged
    environment = os.environ if env is None else env
    properties = [
        {"name": "omgui:platform", "value": platform},
        {"name": "omgui:archive:filename", "value": archive.name},
        {"name": "omgui:archive:sha256", "value": archive_digest},
        {"name": "omgui:archive:size", "value": str(archive.stat().st_size)},
        {"name": "omgui:version", "value": version},
        {"name": "omgui:go:version", "value": build_info["go_version"]},
        {"name": "omgui:go:main-module", "value": build_info["main_path"] or ""},
        {"name": "omgui:excluded:rust-build", "value": json.dumps(rust_build_only)},
        {"name": "omgui:excluded:rust-dev", "value": json.dumps(rust_dev_only)},
        {"name": "omgui:excluded:npm-dev", "value": json.dumps(npm_excluded)},
    ]
    for key, env_name in (
        ("repository", "GITHUB_REPOSITORY"),
        ("commit", "GITHUB_SHA"),
        ("run-id", "GITHUB_RUN_ID"),
        ("run-attempt", "GITHUB_RUN_ATTEMPT"),
        ("workflow", "GITHUB_WORKFLOW_REF"),
        ("ref", "GITHUB_REF"),
    ):
        value = environment.get(env_name)
        if value:
            properties.append({"name": f"omgui:provenance:{key}", "value": value})
    stamp = timestamp or datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")
    serial = uuid.uuid5(uuid.NAMESPACE_URL, f"omgui-sbom:{platform}:{version}:{archive_digest}")
    app_ref = f"omgui@{version}?platform={platform}"
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": f"urn:uuid:{serial}",
        "version": 1,
        "metadata": {
            "timestamp": stamp,
            "tools": [{"vendor": "omgui", "name": "omgui-sbom", "version": "1"}],
            "component": {
                "type": "application",
                "bom-ref": app_ref,
                "name": "omgui",
                "version": version,
                "hashes": [{"alg": "SHA-256", "content": archive_digest}],
                "properties": [
                    {"name": "omgui:platform", "value": platform},
                    {"name": "omgui:archive:filename", "value": archive.name},
                    {"name": "omgui:archive:sha256", "value": archive_digest},
                ],
            },
            "properties": properties,
        },
        "components": components,
        "dependencies": [{"ref": app_ref, "dependsOn": [component["bom-ref"] for component in components]}],
    }


def check_sidecar(archive, sidecar):
    sidecar = Path(sidecar)
    if not sidecar.is_file():
        raise ValueError(f"Checksum sidecar does not exist: {sidecar}")
    lines = [line.strip() for line in sidecar.read_text(encoding="utf-8").splitlines() if line.strip()]
    if len(lines) != 1:
        raise ValueError(f"Checksum sidecar must contain exactly one entry: {sidecar}")
    match = re.fullmatch(r"([0-9a-fA-F]{64})\s+[ *]?(.+)", lines[0])
    if not match:
        raise ValueError(f"Checksum sidecar is malformed: {sidecar}")
    expected_digest, filename = match.group(1).lower(), match.group(2)
    if Path(filename).name != archive.name:
        raise ValueError(f"Checksum sidecar filename mismatch: {filename!r} != {archive.name!r}")
    actual_digest = digest_file(archive)
    if expected_digest != actual_digest:
        raise ValueError(f"Checksum sidecar digest mismatch for {archive.name}")
    return actual_digest


def verify_sbom(archive, sbom_path, platform=None, expected_version=None, sidecar=None, check_contents=True,
                expected_run_id=None, expected_run_attempt=None):
    archive = Path(archive)
    sbom_path = Path(sbom_path)
    if not archive.is_file():
        raise ValueError(f"Archive does not exist: {archive}")
    if not sbom_path.is_file():
        raise ValueError(f"SBOM does not exist: {sbom_path}")
    actual_digest = digest_file(archive)
    document = json.loads(sbom_path.read_text(encoding="utf-8"))
    if not isinstance(document, dict) or document.get("bomFormat") != "CycloneDX":
        raise ValueError("SBOM is not a CycloneDX document")
    if document.get("specVersion") not in ("1.5", "1.6"):
        raise ValueError(f"Unsupported CycloneDX specVersion: {document.get('specVersion')!r}")
    metadata = document.get("metadata")
    if not isinstance(metadata, dict):
        raise ValueError("SBOM metadata is missing")
    component = metadata.get("component")
    if not isinstance(component, dict) or component.get("name") != "omgui" or not component.get("version"):
        raise ValueError("SBOM application component is invalid")
    version = component["version"]
    if expected_version and version != expected_version:
        raise ValueError(f"SBOM version {version} does not match expected {expected_version}")
    metadata_properties = property_map(metadata.get("properties"), "metadata")
    component_properties = property_map(component.get("properties"), "application component")
    for key in ("omgui:platform", "omgui:archive:filename", "omgui:archive:sha256"):
        if key in metadata_properties and key in component_properties and metadata_properties[key] != component_properties[key]:
            raise ValueError(f"SBOM {key} properties disagree")
    properties = dict(component_properties)
    properties.update(metadata_properties)
    sbom_platform = properties.get("omgui:platform")
    if sbom_platform not in PLATFORMS:
        raise ValueError(f"SBOM platform is invalid: {sbom_platform!r}")
    if platform and sbom_platform != platform:
        raise ValueError(f"SBOM platform {sbom_platform} does not match expected {platform}")
    filename = properties.get("omgui:archive:filename")
    if filename != archive.name:
        raise ValueError(f"SBOM archive filename {filename!r} does not match {archive.name!r}")
    bound_digest = properties.get("omgui:archive:sha256")
    if bound_digest != actual_digest:
        raise ValueError(f"SBOM archive digest does not match {archive.name}")
    for property_name, expected in (
        ("omgui:provenance:run-id", expected_run_id),
        ("omgui:provenance:run-attempt", expected_run_attempt),
    ):
        if not expected:
            raise ValueError(f"Expected {property_name} is required")
        if property_name not in properties:
            raise ValueError(f"SBOM {property_name} is missing")
        if properties[property_name] != expected:
            raise ValueError(f"SBOM {property_name} does not match {expected}")
    component_hashes = component.get("hashes")
    if not isinstance(component_hashes, list) or not any(
        isinstance(item, dict) and item.get("alg") == "SHA-256" and item.get("content") == actual_digest
        for item in component_hashes
    ):
        raise ValueError("SBOM application component hash does not match the archive")
    if sidecar is None:
        candidate = Path(f"{archive}.sha256")
        sidecar = candidate if candidate.is_file() else None
    if sidecar is not None:
        sidecar_digest = check_sidecar(archive, sidecar)
        if sidecar_digest != actual_digest:
            raise ValueError(f"Checksum sidecar digest mismatch for {archive.name}")
    components = document.get("components")
    if not isinstance(components, list) or not components:
        raise ValueError("SBOM contains no components")
    refs = set()
    packaged = {}
    for item in components:
        if not isinstance(item, dict):
            raise ValueError("SBOM component is not an object")
        ref = item.get("bom-ref")
        name = item.get("name")
        if not isinstance(ref, str) or not ref or not isinstance(name, str) or not name:
            raise ValueError("SBOM component is missing bom-ref or name")
        if ref in refs:
            raise ValueError(f"Duplicate SBOM bom-ref: {ref}")
        refs.add(ref)
        props = property_map(item.get("properties"), f"component {name}")
        if props.get("omgui:packaged-file") == "true":
            if item.get("type") != "file":
                raise ValueError(f"Packaged file component is not type file: {name}")
            if name in packaged:
                raise ValueError(f"Duplicate packaged file component: {name}")
            packaged[name] = (item, props)
    if check_contents:
        if not packaged:
            raise ValueError("SBOM contains no packaged file inventory")
        files = inspect_archive(archive)
        missing = sorted(set(files) - set(packaged))
        extra = sorted(set(packaged) - set(files))
        if missing or extra:
            raise ValueError(f"SBOM packaged file inventory mismatch (missing={missing}, extra={extra})")
        for path, info in files.items():
            item, props = packaged[path]
            if info["kind"] == "file":
                hashes = item.get("hashes")
                if not isinstance(hashes, list) or not any(
                    isinstance(entry, dict) and entry.get("alg") == "SHA-256" and entry.get("content") == info["sha256"]
                    for entry in hashes
                ):
                    raise ValueError(f"SBOM packaged file hash mismatch: {path}")
                size = props.get("omgui:size")
                if size is not None and size != str(info["size"]):
                    raise ValueError(f"SBOM packaged file size mismatch: {path}")
            elif info["kind"] == "link":
                if props.get("omgui:link-target") != info["link"]:
                    raise ValueError(f"SBOM packaged file link mismatch: {path}")
    return {
        "platform": sbom_platform,
        "version": version,
        "archive_sha256": actual_digest,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description="Generate and verify release SBOMs.")
    subcommands = parser.add_subparsers(dest="command", required=True)
    generate = subcommands.add_parser("generate")
    generate.add_argument("--platform", required=True, choices=sorted(PLATFORMS))
    generate.add_argument("--archive", required=True, type=Path)
    generate.add_argument("--output", type=Path)
    generate.add_argument("--version", default=os.environ.get("RELEASE_VERSION") or None)
    generate.add_argument("--repo", type=Path, default=ROOT)
    verify = subcommands.add_parser("verify")
    verify.add_argument("--platform", choices=sorted(PLATFORMS))
    verify.add_argument("--archive", required=True, type=Path)
    verify.add_argument("--sbom", required=True, type=Path)
    verify.add_argument("--sidecar", type=Path)
    verify.add_argument("--version")
    verify.add_argument("--run-id")
    verify.add_argument("--run-attempt")
    args = parser.parse_args(argv)
    try:
        if args.command == "generate":
            output = args.output or Path(f"{args.archive}.sbom.json")
            document = generate_sbom(args.repo, args.platform, args.archive, expected_version=args.version)
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
            print(f"Wrote SBOM {output} for {args.archive.name}")
        else:
            verify_sbom(
                args.archive,
                args.sbom,
                platform=args.platform,
                expected_version=args.version,
                sidecar=args.sidecar,
                expected_run_id=args.run_id,
                expected_run_attempt=args.run_attempt,
            )
            print(f"Verified SBOM {args.sbom} for {args.archive.name}")
    except (OSError, ValueError, RuntimeError, tarfile.TarError, json.JSONDecodeError, subprocess.SubprocessError) as error:
        print(f"sbom: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
