#!/usr/bin/env python3
"""Select and check the headless Rust packages before running CI builds."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from time import monotonic


# The shared theme model uses iced_core color, font and geometry values, not the UI runtime.
DESKTOP_DEPS = re.compile(r"^(?:iced(?!_core v)(?:[-_]\S*)?|omgui(?:-ui-\S*)?|wgpu(?:[-_]\S*)?|winit) v")
WORKSPACE_HACK = "omgui-workspace-hack"
# Test-harness compile seconds from the Linux CI timings in #666. New and
# smaller crates get the upper bound reported for the rest of that sample.
WEIGHTS = {"omgui-harness": 26, "omgui-surfaces": 17, "omgui-mcp": 12}
OTHER_WEIGHT = 6
TEST_TARGETS = ("--lib", "--bins", "--test", "*")


def cargo_output(*args):
    return subprocess.check_output(("cargo", *args), encoding="utf-8")


def backend_packages(workspace):
    return sorted(
        pkg["name"] for pkg in workspace["packages"]
        if pkg["name"] not in ("omgui", WORKSPACE_HACK) and not pkg["name"].startswith("omgui-ui-")
    )


def shard_packages(packages, count):
    """Put the longest remaining crate on the lightest shard; ties are deterministic."""
    shards = [[] for _ in range(count)]
    weights = [0] * count
    for name in sorted(packages, key=lambda name: (-WEIGHTS.get(name, OTHER_WEIGHT), name)):
        index = min(range(count), key=weights.__getitem__)
        shards[index].append(name)
        weights[index] += WEIGHTS.get(name, OTHER_WEIGHT)
    return [sorted(shard) for shard in shards]


def package_args(names):
    return [arg for name in names for arg in ("-p", name)]


def check_dependencies(selection, *, shipping=False):
    features = () if shipping else ("--all-features",)
    edges = "normal,build" if shipping else "normal,build,dev"
    tree = cargo_output(
        "tree", "--locked", "--target", "all", *features,
        "--edges", edges, "--prefix", "none", "--format", "{p}", *selection,
    )
    forbidden = sorted({
        line for line in tree.splitlines()
        if DESKTOP_DEPS.match(line) or (shipping and line.startswith(f"{WORKSPACE_HACK} v"))
    })
    if forbidden:
        raise SystemExit("Headless packages pull in forbidden dependencies:\n" + "\n".join(forbidden))


def compiled_dependencies(messages, workspace_ids):
    rebuilt = set()
    units = 0
    for message in messages:
        if message["reason"] == "compiler-message":
            rendered = message["message"].get("rendered")
            if rendered:
                sys.stderr.write(rendered)
        if message["reason"] == "compiler-artifact" and not message["fresh"]:
            package = message["package_id"]
            if package not in workspace_ids:
                rebuilt.add(package)
                units += 1
    return len(rebuilt), units


def cargo_messages(stdout):
    # Build scripts and proc macros may write non-JSON lines to Cargo's stdout.
    for line in stdout:
        if line.startswith("{"):
            yield json.loads(line)
        else:
            sys.stderr.write(line)


def measure_build(selection, workspace_ids):
    start = monotonic()
    with subprocess.Popen((
        "cargo", "test", "--locked", "--profile", "ci", "--no-run",
        "--message-format=json", "--timings", *TEST_TARGETS, *selection,
    ), stdout=subprocess.PIPE, encoding="utf-8") as process:
        packages, units = compiled_dependencies(cargo_messages(process.stdout), workspace_ids)
        if process.wait():
            raise SystemExit(process.returncode)
    print(f"Build: {monotonic() - start:.1f}s; third-party packages compiled: {packages} ({units} units)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=("backend", "doctests", "remote-video", "addon"))
    parser.add_argument("--check-only", action="store_true", help="check dependencies without building")
    parser.add_argument("--shard", type=int, default=1, help="1-based backend shard")
    parser.add_argument("--shards", type=int, default=1, help="number of backend shards")
    parser.add_argument("--list-packages", action="store_true", help="print the selected backend shard without building")
    parser.add_argument("--build-only", action="store_true", help="build backend tests and report dependency recompiles")
    parser.add_argument("--without-unification", action="store_true", help="omit the workspace hack for a measurement baseline")
    args = parser.parse_args()
    if not 1 <= args.shard <= args.shards:
        parser.error("require 1 <= --shard <= --shards")
    if args.suite != "backend" and (args.shards != 1 or args.list_packages or args.build_only or args.without_unification):
        parser.error("sharding and reuse measurements only apply to the backend suite")
    os.chdir(Path(__file__).resolve().parents[1])

    if args.suite == "addon":
        # Check the same default-feature Rust roots used to stage Electron.
        check_dependencies(package_args(("omgui-app-node", "omgui-mcp", "omgui-sandbox-stub")), shipping=True)
        return

    if args.suite == "remote-video":
        selection = ["-p", "omgui-surfaces", "--features", "remote-video"]
    else:
        workspace = json.loads(cargo_output("metadata", "--locked", "--no-deps", "--format-version=1"))
        packages = backend_packages(workspace)
        if args.shards > len(packages):
            parser.error(f"{args.shards} shards for {len(packages)} backend packages would leave a shard empty")
        packages = shard_packages(packages, args.shards)[args.shard - 1]
        if args.list_packages:
            print(*packages, sep="\n")
            return
        print(f"Backend shard {args.shard}/{args.shards}: {', '.join(packages)}", flush=True)
        selection = package_args(packages)
        if not args.without_unification:
            selection.extend(("--features", WORKSPACE_HACK))
    check_dependencies(selection)
    if args.check_only:
        return
    if args.build_only:
        measure_build(selection, frozenset(workspace["workspace_members"]))
        return
    if args.suite == "backend":
        subprocess.run(("cargo", "build", "--locked", "--profile", "ci", "-p", "omgui-sandbox-stub"), check=True)
        suffix = ".exe" if os.name == "nt" else ""
        target_dir = Path(workspace["target_directory"])
        os.environ["OMGUI_SANDBOX_STUB"] = str((target_dir / "ci" / f"omgui-sandbox-stub{suffix}").resolve())
    if args.suite == "doctests":
        subprocess.run(("cargo", "test", "--locked", "--profile", "ci", "--doc", *selection), check=True)
    else:
        subprocess.run((
            "cargo", "nextest", "run", "--locked", "--cargo-profile", "ci", "--no-fail-fast",
            *TEST_TARGETS, *selection,
        ), check=True)


if __name__ == "__main__":
    main()
