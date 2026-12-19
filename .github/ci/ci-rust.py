#!/usr/bin/env python3
"""Build, archive and test the planned headless Rust packages."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from time import monotonic

import ci_backend as backend
from evidence import record, report

DESKTOP_DEPS = re.compile(r"^(?:(?:iced|wgpu)(?:[-_]\S*)?|winit) v")

def cargo_output(*args):
    return subprocess.check_output(("cargo", *args), encoding="utf-8")

def check_dependencies(selection):
    tree = cargo_output(
        "tree", "--locked", "--target", "all", "--all-features",
        "--edges", "normal,build,dev", "--prefix", "none", "--format", "{p}", *selection,
    )
    forbidden = sorted({line for line in tree.splitlines() if DESKTOP_DEPS.match(line)})
    if forbidden:
        raise SystemExit("Headless packages pull in desktop dependencies:\n" + "\n".join(forbidden))

def workspace():
    return json.loads(cargo_output("metadata", "--format-version=1", "--locked", "--no-deps"))


def package_args(packages):
    if packages == "all":
        return ["--workspace"]
    args = [arg for package in packages for arg in ("-p", package)]
    if "omgui-ci-features" not in packages:
        args.extend(("-p", "omgui-ci-features"))
    return args


def artifact_key(package, profile, *extra_inputs):
    metadata = workspace()
    root = Path(metadata["workspace_root"])
    packages = {Path(pkg["manifest_path"]).parent: pkg for pkg in metadata["packages"]}
    targets = {package}
    if package == "omgui-app-node":
        targets.add("omgui-mcp")
        if os.environ["RUNNER_OS"] == "macOS":
            targets.add("omgui-project-files")
    dependencies = {path for path, pkg in packages.items() if pkg["name"] in targets}
    pending = list(dependencies)
    while pending:
        for dep in packages[pending.pop()]["dependencies"]:
            if dep["kind"] != "dev" and dep.get("path"):
                child = Path(dep["path"])
                if child not in dependencies:
                    dependencies.add(child)
                    pending.append(child)
    paths = [path.relative_to(root).as_posix() for path in sorted(dependencies)]
    files = subprocess.check_output([
        "git", "ls-files", "--stage", "-z", "--", ".cargo", ".gitattributes", "Cargo.toml",
        "Cargo.lock", "rust-toolchain", "rust-toolchain.toml", "tooling/toolchains.json",
        ".github/actions", ".github/workflows/ci.yml", ".github/workflows/ci-rust-backend.yml",
        ".github/ci/ci-rust.py", ".github/ci/ci_backend.py",
        *((path / "Cargo.toml").relative_to(root).as_posix() for path in packages),
        *extra_inputs, *paths,
    ], cwd=root)
    build = [package, profile]
    if package == "omgui-app-node":
        build.append(os.environ["NODE_VERSION"])
    digest = hashlib.sha256(files)
    digest.update(backend.build_environment(include_go=False))
    digest.update(json.dumps(build, sort_keys=True).encode())
    return f"{package}-{os.environ['RUNNER_OS']}-{os.environ['RUNNER_ARCH']}-{digest.hexdigest()}"

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=("backend", "clippy", "doctests", "addon"))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-only", action="store_true", help="check dependencies without building")
    mode.add_argument("--cache-key", action="store_true", help="emit the native addon cache key for Actions")
    mode.add_argument("--find-archive", action="store_true", help="locate the native addon in prior CI runs")
    mode.add_argument("--prepare", action="store_true", help="emit backend build inputs for Actions")
    mode.add_argument("--archive-to", type=Path, help="compile backend tests to a nextest archive")
    mode.add_argument("--run-from", type=Path, help="run a backend test stage from a nextest archive")
    mode.add_argument("--run", action="store_true", help="compile and run a backend test stage in the workspace")
    parser.add_argument("--stage", choices=("unit", "integration"))
    parser.add_argument("--skip-dependency-check", action="store_true",
                        help="the Linux workspace job checks all targets and features separately")
    args = parser.parse_args()
    if (args.prepare or args.archive_to or args.run_from or args.run) and args.suite != "backend":
        parser.error("archive options require the backend suite")
    if (args.run_from is None and not args.run) != (args.stage is None):
        parser.error("--run-from or --run and --stage must be used together")
    if (args.cache_key or args.find_archive) and args.suite != "addon":
        parser.error("native cache options require the addon suite")
    if args.skip_dependency_check and (args.check_only or args.suite == "addon"):
        parser.error("cannot skip the only requested dependency check")
    if args.suite == "backend" and not (args.check_only or args.prepare or args.archive_to or args.run_from or args.run):
        parser.error("backend requires --check-only, --prepare, --archive-to, --run-from or --run")

    os.chdir(backend.ROOT)
    if args.cache_key:
        print("key=" + artifact_key("omgui-app-node", os.environ["ADDON_PROFILE"], "desktop/addon/build.mjs"))
        return
    if args.find_archive:
        if hit := backend.prior_archive(os.environ["ADDON_KEY"], json.loads(os.environ["ADDON_SOURCES"])):
            print(f"source={hit[0]}")
            print(f"artifact={hit[1]}")
        return
    if not args.skip_dependency_check and not args.run_from:
        check_dependencies(["-p", "omgui-app-node"] if args.suite == "addon" else ["--workspace"])
    if args.check_only and args.suite == "backend":
        raise SystemExit(subprocess.call(["cargo", "machete"]))
    if args.check_only or args.suite == "addon":
        return

    plan = json.loads(os.environ["CI_RUST_PLAN"])
    packages = plan["packages"]
    if args.run_from:
        backend.run_archive(args.run_from, args.stage, plan)
    elif args.run:
        backend.run_workspace(["--locked", "--cargo-profile", "ci", *package_args(packages)], args.stage, plan)
    elif args.suite == "clippy":
        command = ("cargo", "clippy", "--color", "never", "--locked", "--profile", "ci",
                   "--all-targets", *package_args(packages), "--", "-D", "warnings")
        raise SystemExit(subprocess.call(command))
    elif args.suite == "doctests":
        if packages != "all":
            selected = set(packages)
            packages = [pkg["name"] for pkg in workspace()["packages"] if pkg["name"] in selected
                        and any(target["doctest"] for target in pkg["targets"])]
        passed = []
        if packages:
            command = ("cargo", "test", "--color", "never", "--locked", "--profile", "ci", "--doc", *package_args(packages))
            with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8") as proc:
                target = None
                for line in proc.stdout:
                    print(line, end="")
                    if match := re.fullmatch(r"Doc-tests (\S+)", line.strip()):
                        target = match[1]
                        start = monotonic()
                    elif target and line.startswith(("test result: ok.", "test result: FAILED.")):
                        status = "passed" if line.startswith("test result: ok.") else "failed"
                        report("doctest:" + target, status, (monotonic() - start) * 1000)
                        if status == "passed":
                            passed.append("doctest:" + target)
                        target = None
            if proc.returncode:
                raise SystemExit(proc.returncode)
        record(passed)
    elif args.archive_to:
        backend.archive(args.archive_to, ["--locked", "--cargo-profile", "ci", *package_args(packages)], plan)
    else:
        paths = backend.runtime_paths(plan)
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            for name in ("stub", "netd"):
                print(f"{name}={str(plan[name]).lower()}", file=output)
            if plan["stub"]:
                print("stub_key=" + artifact_key("omgui-sandbox-stub", "ci"), file=output)
                print(f"stub_path={paths['OMGUI_SANDBOX_STUB']}", file=output)
            if plan["netd"]:
                print(f"netd_path={paths['OMGUI_NETD']}", file=output)
            if os.getenv("RUST_INPUTS") and os.environ["GITHUB_EVENT_NAME"] in ("pull_request", "merge_group"):
                key = backend.cache_key()
                print("cache_key=" + key, file=output)
                if hit := backend.prior_archive(key, json.loads(os.environ["RUST_SOURCES"])):
                    print(f"source={hit[0]}", file=output)
                    print(f"artifact={hit[1]}", file=output)

if __name__ == "__main__":
    main()
