#!/usr/bin/env python3
"""Compile a warm-tests lane in place while its test runtime is prepared.

Used by .github/workflows/warm-tests.yml after warm-target has restored the
seeded target directory. One step, so the background work provably finishes
inside it on both operating systems:

  foreground  cargo test --no-run with the lane's exact production selector,
              then `cargo build -p omgui-sandbox-stub` (ci-platform's order)
  background  Linux test runtime packages (xvfb, mesa, ...), pinned OMP
              release (sha256-checked), and the test-tagged omgui-netd that
              warm-go.yml's `netd (<os>)` job uploads to this run as
              warm-netd-<os>-<run_attempt>

The nextest steps that follow rebuild nothing: they hand cargo the same
selector, profile and features, so cargo finds every unit fresh. On success
OMGUI_NETD, OMGUI_SANDBOX_STUB (and ICED_TEST_BACKEND on Windows) go to
GITHUB_ENV and the OMP directory to GITHUB_PATH, as in ci-platform's test job.

Usage: warm-tests.py build {default|remote-video}
Environment: GH_TOKEN, plus the standard GITHUB_* / RUNNER_* variables.
"""

import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile

WINDOWS = os.name == "nt"
OS = "windows" if WINDOWS else "linux"
EXE = ".exe" if WINDOWS else ""

# Production test-archive selectors (ci-platform.yml `build`). default is the
# union of the lib and rest archives: both are `--workspace` test-mode builds,
# so they resolve one feature set and one set of test binaries.
SELECTORS = {
    "default": ["--workspace", "--lib", "--bins", "--test", "*"],
    "remote-video": ["-p", "omgui-surfaces", "-p", "omgui-ui-surfaces", "-p", "omgui", "--features", "omgui/remote-video"],
}

LINUX_PACKAGES = ["xvfb", "libxkbcommon-dev", "libwayland-dev", "libvulkan1", "mesa-vulkan-drivers"]

OMP_VERSION = "v19.0.0"
OMP = {
    "linux": ("omp-linux-x64", "c7cc5c8d505053c8ffaf180417e5d5c781235b9d936f286810560151120109bf", "omp"),
    "windows": ("omp-windows-x64.exe", "36ac685c7b932f4bb81ccc5a7116abee90575d32110e74dd2a066e082690d941", "omp.exe"),
}

NETD_WAIT_SECONDS = 600
NETD_POLL_SECONDS = 4

TEMP = os.path.join(os.environ.get("RUNNER_TEMP", "."), "warm-tests")
T0 = time.monotonic()


def mark(phase, started):
    print(f"WARM-TESTS: {phase} {time.monotonic() - started:.1f}s (at {time.monotonic() - T0:.1f}s)", flush=True)


def run(cmd, log=None):
    """Run cmd; stream to stdout, or capture into log (a list) for background tasks."""
    if log is None:
        print("+ " + " ".join(cmd), flush=True)
        subprocess.run(cmd, check=True)
        return
    log.append("+ " + " ".join(cmd))
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    log.append(proc.stdout)
    if proc.returncode:
        raise RuntimeError(f"{cmd[0]} exited {proc.returncode}")


def gh_api(path, binary=False):
    proc = subprocess.run(["gh", "api", path], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode:
        raise RuntimeError(f"gh api {path}: {proc.stderr.decode(errors='replace').strip()}")
    return proc.stdout if binary else json.loads(proc.stdout)


def install_linux_runtime(log):
    run(["sudo", "apt-get", "update"], log)
    run(["sudo", "apt-get", "install", "-y", *LINUX_PACKAGES], log)
    return {}


def install_omp(log):
    asset, digest, name = OMP[OS]
    url = f"https://github.com/can1357/oh-my-pi/releases/download/{OMP_VERSION}/{asset}"
    for attempt in range(1, 4):
        try:
            with urllib.request.urlopen(url, timeout=120) as resp:
                data = resp.read()
            break
        except OSError as err:
            log.append(f"OMP download attempt {attempt} failed: {err}")
            if attempt == 3:
                raise
            time.sleep(2 * attempt)
    actual = hashlib.sha256(data).hexdigest()
    if actual != digest:
        raise RuntimeError(f"OMP {asset} sha256 {actual} != pinned {digest}")
    directory = os.path.join(TEMP, "omp")
    os.makedirs(directory, exist_ok=True)
    path = os.path.join(directory, name)
    with open(path, "wb") as f:
        f.write(data)
    os.chmod(path, 0o755)
    log.append(f"{path}: sha256 {actual} OK")
    return {"path": directory}


def fetch_netd(log):
    repo, run_id = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_RUN_ID"]
    name = f"warm-netd-{OS}-{os.environ['GITHUB_RUN_ATTEMPT']}"
    job_suffix = f"netd ({OS})"
    deadline = time.monotonic() + NETD_WAIT_SECONDS
    polls = 0
    while True:
        polls += 1
        found = [a for a in gh_api(f"repos/{repo}/actions/runs/{run_id}/artifacts?name={name}")["artifacts"] if not a["expired"]]
        if found:
            break
        jobs = gh_api(f"repos/{repo}/actions/runs/{run_id}/attempts/{os.environ['GITHUB_RUN_ATTEMPT']}/jobs?per_page=100")["jobs"]
        failed = [j for j in jobs if j["name"].endswith(job_suffix) and j["status"] == "completed" and j["conclusion"] != "success"]
        if failed:
            raise RuntimeError(f"{failed[0]['name']} finished {failed[0]['conclusion']} without uploading {name}")
        if time.monotonic() > deadline:
            raise RuntimeError(f"{name} not uploaded to run {run_id} within {NETD_WAIT_SECONDS}s")
        time.sleep(NETD_POLL_SECONDS)
    artifact = found[0]
    data = gh_api(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip", binary=True)
    directory = os.path.join(TEMP, "netd")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        members = archive.namelist()
        if members != [f"omgui-netd{EXE}"]:
            raise RuntimeError(f"{name} holds {members}, expected only omgui-netd{EXE}")
        archive.extractall(directory)
    path = os.path.join(directory, f"omgui-netd{EXE}")
    os.chmod(path, 0o755)
    log.append(f"{name} (artifact {artifact['id']}, {artifact['size_in_bytes']} bytes) after {polls} poll(s) -> {path}")
    return {"path": path}


class Task(threading.Thread):
    def __init__(self, name, fn):
        super().__init__(name=name, daemon=True)
        self.fn, self.log, self.result, self.error, self.seconds = fn, [], None, None, 0.0

    def run(self):
        started = time.monotonic()
        try:
            self.result = self.fn(self.log)
        except Exception as err:  # reported, and fails the step, at join
            self.error = err
        self.seconds = time.monotonic() - started


def build(lane):
    os.makedirs(TEMP, exist_ok=True)
    tasks = [Task("omp", install_omp), Task("netd", fetch_netd)]
    if not WINDOWS:
        tasks.insert(0, Task("linux-runtime", install_linux_runtime))
    for task in tasks:
        task.start()

    started = time.monotonic()
    run(["cargo", "test", "--no-run", *SELECTORS[lane], "--profile", "ci", "--locked", "--timings"])
    mark(f"cargo test --no-run ({lane})", started)
    started = time.monotonic()
    # Tests take the stub from OMGUI_SANDBOX_STUB instead of running cargo.
    run(["cargo", "build", "-p", "omgui-sandbox-stub", "--profile", "ci", "--locked"])
    stub = os.path.join(TEMP, f"omgui-sandbox-stub{EXE}")
    shutil.copy2(os.path.join("target", "ci", f"omgui-sandbox-stub{EXE}"), stub)
    mark("sandbox stub", started)

    started = time.monotonic()
    failed = []
    for task in tasks:
        task.join()
        print(f"::group::{task.name} ({task.seconds:.1f}s{', FAILED' if task.error else ''})")
        print("\n".join(task.log))
        print("::endgroup::", flush=True)
        if task.error:
            print(f"::error::{task.name}: {task.error}", flush=True)
            failed.append(task.name)
    mark("runtime join wait", started)
    if failed:
        sys.exit(1)

    results = {task.name: task.result for task in tasks}
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
        env.write(f"OMGUI_NETD={results['netd']['path']}\n")
        env.write(f"OMGUI_SANDBOX_STUB={stub}\n")
        if WINDOWS:
            env.write("ICED_TEST_BACKEND=tiny-skia\n")
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as path:
        path.write(results["omp"]["path"] + "\n")


def main():
    if len(sys.argv) != 3 or sys.argv[1] != "build" or sys.argv[2] not in SELECTORS:
        sys.exit(f"usage: {sys.argv[0]} build {{{'|'.join(SELECTORS)}}}")
    build(sys.argv[2])


if __name__ == "__main__":
    main()
