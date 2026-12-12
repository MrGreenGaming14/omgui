#!/usr/bin/env python3
"""Select and check the headless Rust packages before running CI builds."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess

import ci_integrations as integrations


# Include build and dev dependencies, even those enabled only on other platforms.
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=("backend", "doctests", "remote-video", "addon"))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-only", action="store_true", help="check dependencies without building")
    mode.add_argument("--compile-to", type=Path, help="build tests and write nextest binary metadata for later execution")
    parser.add_argument("--skip-dependency-check", action="store_true",
                        help="the Linux workspace job checks all targets and features separately")
    args = parser.parse_args()
    if args.compile_to and args.suite not in ("backend", "remote-video"):
        parser.error("--compile-to requires a nextest suite")
    if args.skip_dependency_check and (args.check_only or args.suite == "addon"):
        parser.error("cannot skip the only requested dependency check")
    os.chdir(Path(__file__).resolve().parents[1])

    if args.suite == "addon":
        selection = ["-p", "omgui-app-node"]
    elif args.suite == "remote-video":
        selection = ["-p", "omgui-surfaces", "--features", "remote-video"]
    else:
        selection = ["--workspace"]
    if not args.skip_dependency_check:
        check_dependencies(selection)
    if args.check_only or args.suite == "addon":
        return

    tests = integrations.inventory()
    plan = os.getenv("CI_RUST_PLAN")
    metadata = integrations.workspace() if os.name == "nt" or plan and plan != "full" else None
    packages, targets = integrations.build_plan(tests, plan, metadata)
    if args.suite == "remote-video":
        targets = {key for key in targets if key.startswith("omgui-surfaces:")}
    elif packages is not None:
        selection = [arg for package in sorted(packages) for arg in ("-p", package)]
        # Keep the features normally enabled on these crates by other workspace members.
        features = {f"{dep['name']}/{feature}" for pkg in metadata["packages"]
                    for dep in pkg["dependencies"] if dep.get("path") and dep["name"] in packages
                    for feature in dep["features"]}
        if features:
            selection.extend(("--features", ",".join(sorted(features))))

    if args.suite == "doctests":
        if packages is None or any(target["doctest"] for pkg in metadata["packages"]
                                   if pkg["name"] in packages for target in pkg["targets"]):
            subprocess.run(("cargo", "test", "--locked", "--profile", "ci", "--doc", *selection), check=True)
        return

    if os.name == "nt":
        targets = integrations.windows_targets(targets, metadata)
    requirements = integrations.runtime_requirements(tests, packages, targets)
    if requirements["stub"]:
        subprocess.run(("cargo", "build", "--locked", "--profile", "ci", "-p", "omgui-sandbox-stub"), check=True)
        suffix = ".exe" if os.name == "nt" else ""
        target_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
        os.environ["OMGUI_SANDBOX_STUB"] = str((target_dir / "ci" / f"omgui-sandbox-stub{suffix}").resolve())
        if args.compile_to and "GITHUB_ENV" in os.environ:
            with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
                print("OMGUI_SANDBOX_STUB=" + os.environ["OMGUI_SANDBOX_STUB"], file=env)

    if args.suite == "backend" and args.compile_to and "GITHUB_OUTPUT" in os.environ:
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            for name, needed in requirements.items():
                print(f"{name}={str(needed).lower()}", file=output)
    names = sorted({key.split(":")[1] for key in targets})
    if packages is None and os.name != "nt":
        names = ["*"]
    build = ["--locked", "--cargo-profile", "ci", "--lib", "--bins", *selection]
    for name in names:
        build.extend(("--test", name))
    if args.compile_to:
        # Same runner and target directory: reuse the binaries without packing an archive.
        with args.compile_to.open("wb") as metadata:
            subprocess.run(("cargo", "nextest", "list", "--list-type", "binaries-only",
                            "--message-format", "json", *build), stdout=metadata, check=True)
        binaries = json.loads(args.compile_to.read_bytes())["rust-binaries"]
        actual = {key.replace("::", ":", 1) for key, binary in binaries.items() if binary["kind"] == "test"}
        integrations.check_targets(targets, actual)
    else:
        subprocess.run(("cargo", "nextest", "run", "--no-fail-fast", *build), check=True)


if __name__ == "__main__":
    main()
