#!/usr/bin/env python3
"""Select and check the headless Rust packages before running CI builds."""

import argparse
import os
from pathlib import Path
import re
import subprocess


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
    parser.add_argument("--check-only", action="store_true", help="check dependencies without building")
    args = parser.parse_args()
    os.chdir(Path(__file__).resolve().parents[1])

    if args.suite == "addon":
        selection = ["-p", "omgui-app-node"]
    elif args.suite == "remote-video":
        selection = ["-p", "omgui-surfaces", "--features", "remote-video"]
    else:
        selection = ["--workspace"]
    check_dependencies(selection)
    if args.check_only or args.suite == "addon":
        return

    if args.suite == "backend":
        subprocess.run(("cargo", "build", "--locked", "--profile", "ci", "-p", "omgui-sandbox-stub"), check=True)
        suffix = ".exe" if os.name == "nt" else ""
        target_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
        os.environ["OMGUI_SANDBOX_STUB"] = str((target_dir / "ci" / f"omgui-sandbox-stub{suffix}").resolve())
    if args.suite == "doctests":
        subprocess.run(("cargo", "test", "--locked", "--profile", "ci", "--doc", *selection), check=True)
    else:
        subprocess.run((
            "cargo", "nextest", "run", "--locked", "--cargo-profile", "ci", "--no-fail-fast",
            "--lib", "--bins", "--test", "*", *selection,
        ), check=True)


if __name__ == "__main__":
    main()
