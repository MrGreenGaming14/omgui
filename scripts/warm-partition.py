#!/usr/bin/env python3
"""Package-partitioned warm test lanes: an alternative to warm-tests.py's
"every lane compiles the whole workspace", wired into warm-tests.yml.

warm-tests v1 runs `cargo test --workspace --lib --bins --test '*'` on every
lane and slices only the test run, so each Linux/Windows lane pays the full
first-party compile of the seed->head delta. Here a lane compiles only the
packages whose tests it runs:

  app      `-p omgui --lib --bins`, nextest-sliced over N lanes (omgui's lib
           tests are 72% of Windows and 73% of Linux test time)
  harness  (v2 Windows) `-p omgui-harness`, its own lane
  libs     every other workspace package, all targets, one lane (Linux: plus
           production's `cargo test --workspace --doc`)

Hazard: a `-p` subset resolves first-party features differently from
`--workspace` (resolver 2 unifies dev-dependency features only for the
selected members, and `default` is only implied for selected members). Any
feature drift changes the unit's metadata hash, so the lane would neither run
production's test binaries nor reuse the `--workspace` seed. `plan` models
Cargo's resolution from the manifests, adds the `--features pkg/feat` that
restore the `--workspace` set (pkg must be a selected member or a direct
dependency of one), and refuses a lane it cannot reconcile. Third-party
features are pinned by omgui-workspace-hack (cargo-hakari, every member
depends on it, host + target, both CI platforms). The static model is only
the planner: `verify` is the authority, comparing every Cargo JSON
`compiler-artifact` / `build-script-executed` record a lane produced with the
`--workspace` control's (package id, target kinds/name, profile incl. test,
features, filenames with metadata hash, out_dir), and proving the lanes'
test executables cover exactly the control's.

Subcommands
  plan  [--os linux|windows] [--layout v1|v2] [--json]
        Lanes, cargo selectors, feature reconciliation and the static
        coverage proof (every lib/bin/test target of every member in exactly
        one lane; sliced lanes cover 1..N). Reads manifests only.
  build <os> <lane> <slice> [--layout]   (CI) Compile the lane in place with
        `--message-format=json-render-diagnostics`, saved to
        target/warm-partition/<os>-<lane>-<slice>.jsonl; build the sandbox
        stub; prepare the test runtime in the background (reuses
        warm-tests.py). Exports WARM_PARTITION_ARGS (shell-quoted: the
        lane's `--partition slice:k/N` and exact cargo selector) for the
        workflow's visible `cargo nextest run` step, which then compiles
        nothing.
  control <os>          (CI) The `--workspace` control compile, JSON saved to
        target/warm-partition/<os>-control.jsonl (no tests run).
  verify --control F LANE.jsonl...
        Cross-check; exit 1 on any drift, coverage gap or unfinished build.
  verify-plan <os> --dir D [--layout]
        (CI) verify over D, requiring exactly <os>-control.jsonl plus one
        <os>-<lane>-<k>.jsonl for every lane and slice in the plan; a
        missing or extra file fails.
  model --run ID [--layout ...]
        Estimate lane walls from a production ci.yml run: per-unit compile
        durations (cargo-timing.html artifacts, list-scheduled on 4 jobs over
        the first-party DAG), test time per binary (nextest PASS lines),
        dirty set = reverse closure of packages changed since --seed-sha.

Never runs anything but read-only git/gh calls locally except under `build`
and `control`, which are meant for hosted runners.
"""

import argparse
import collections
import glob
import heapq
import importlib.util
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "target", "warm-partition")
HACK = "omgui-workspace-hack"
APP = "omgui"
PROFILE = ["--profile", "ci", "--locked"]

# Lane layouts. `slices` = nextest `slice:k/N` lanes sharing one selector.
# v1 keeps warm-tests' job counts (Linux 2 default lanes, Windows 4).
# v2 is the second experiment: more app slices, harness split off on Windows.
LAYOUTS = {
    "v1": {
        "linux": [("app", [APP], 1, False), ("libs", None, 1, True)],
        "windows": [("app", [APP], 3, False), ("libs", None, 1, False)],
    },
    "v2": {
        "linux": [("app", [APP], 2, False), ("libs", None, 1, True)],
        "windows": [("app", [APP], 4, False), ("harness", ["omgui-harness"], 1, False), ("libs", None, 1, False)],
    },
}


# ---------------------------------------------------------------- workspace


def load_workspace():
    root = tomllib.load(open(os.path.join(ROOT, "Cargo.toml"), "rb"))
    ws_deps = root["workspace"].get("dependencies", {})
    members = {}
    for pattern in root["workspace"]["members"]:
        for manifest in sorted(glob.glob(os.path.join(ROOT, pattern, "Cargo.toml"))):
            m = tomllib.load(open(manifest, "rb"))
            members[m["package"]["name"]] = (os.path.dirname(manifest), m)
    pkgs = {}
    for name, (directory, m) in members.items():
        edges = {"normal": {}, "dev": {}, "build": {}}
        sections = [(k, m.get(s, {})) for k, s in (("normal", "dependencies"), ("dev", "dev-dependencies"), ("build", "build-dependencies"))]
        # Target-specific first-party edges are treated as active on every platform (conservative).
        for spec in m.get("target", {}).values():
            sections += [(k, spec.get(s, {})) for k, s in (("normal", "dependencies"), ("dev", "dev-dependencies"), ("build", "build-dependencies"))]
        for kind, deps in sections:
            for key, spec in deps.items():
                spec = spec if isinstance(spec, dict) else {"version": spec}
                dep = spec.get("package", key)
                if spec.get("workspace"):
                    w = ws_deps.get(key, {})
                    w = w if isinstance(w, dict) else {}
                    dep = w.get("package", dep)
                    default = spec.get("default-features", w.get("default-features", True))
                    features = set(w.get("features", [])) | set(spec.get("features", []))
                else:
                    default = spec.get("default-features", True)
                    features = set(spec.get("features", []))
                if dep in members:
                    edges[kind][dep] = (default or edges[kind].get(dep, (False,))[0],
                                        features | edges[kind].get(dep, (False, set()))[1],
                                        spec.get("optional", False), key)
        pkgs[name] = {"dir": directory, "edges": edges, "features": m.get("features", {}), "targets": targets(name, directory, m)}
    return pkgs


def targets(name, directory, m):
    pkg = m["package"]
    out = []
    lib = m.get("lib", {})
    if lib.get("path") or os.path.exists(os.path.join(directory, "src", "lib.rs")):
        out.append(("lib", lib.get("name", name.replace("-", "_"))))
    bins = {b["name"] for b in m.get("bin", [])}
    if pkg.get("autobins", True):
        if os.path.exists(os.path.join(directory, "src", "main.rs")) and not any(b.get("path") == "src/main.rs" for b in m.get("bin", [])):
            bins.add(name)
        bins |= {os.path.splitext(os.path.basename(p))[0] for p in glob.glob(os.path.join(directory, "src", "bin", "*.rs"))}
        bins |= {os.path.basename(os.path.dirname(p)) for p in glob.glob(os.path.join(directory, "src", "bin", "*", "main.rs"))}
    out += [("bin", b) for b in sorted(bins)]
    tests = {t["name"] for t in m.get("test", [])}
    if pkg.get("autotests", True):
        tests |= {os.path.splitext(os.path.basename(p))[0] for p in glob.glob(os.path.join(directory, "tests", "*.rs"))}
        tests |= {os.path.basename(os.path.dirname(p)) for p in glob.glob(os.path.join(directory, "tests", "*", "main.rs"))}
    out += [("test", t) for t in sorted(tests)]
    return out


def resolve(pkgs, selected, extra=()):
    """First-party features of `cargo test` over `selected` (resolver 2, host == target).

    Members in `selected` get `default`; normal and build edges of every reached
    package and dev edges of selected members request features. `extra` holds
    CLI `pkg/feat` requests. Returns {package: sorted features} for reached packages.
    """
    req = collections.defaultdict(set)
    for p in selected:
        req[p].add("default")
    for p, f in extra:
        req[p].add(f)
    while True:
        enabled, reached, stack = {}, set(), list(selected)
        # Feature closure per package from its requests.
        def expand(p):
            out, deps_on, todo = set(), set(), list(req[p])
            while todo:
                f = todo.pop()
                if f in out or (f == "default" and "default" not in pkgs[p]["features"]):
                    continue
                out.add(f)
                for item in pkgs[p]["features"].get(f, []):
                    if item.startswith("dep:"):
                        deps_on.add(item[4:])
                    elif "/" in item:
                        dep, feat = item.split("/", 1)
                        weak = dep.endswith("?")
                        dep = dep.rstrip("?")
                        if not weak:
                            deps_on.add(dep)
                        deps_on.add((dep, feat, weak))
                    else:
                        todo.append(item)
            return out, deps_on
        grew = False
        while stack:
            p = stack.pop()
            if p in reached:
                continue
            reached.add(p)
            feats, deps_on = expand(p)
            enabled[p] = feats
            kinds = ["normal", "build"] + (["dev"] if p in selected else [])
            active = {}
            for kind in kinds:
                for dep, (default, features, optional, key) in pkgs[p]["edges"][kind].items():
                    if optional and key not in deps_on and dep not in deps_on:
                        continue
                    active.setdefault(dep, [key, set()])[1].update(set(features) | ({"default"} if default else set()))
            for dep, (_, new) in active.items():
                if not new <= req[dep]:
                    req[dep] |= new
                    grew = True
                stack.append(dep)
            for item in deps_on:
                if isinstance(item, tuple):
                    name, feat, weak = item
                    target = next((d for d, (key, _) in active.items() if name in (d, key)), None)
                    if target and feat not in req[target]:
                        req[target].add(feat)
                        grew = True
        if not grew:
            return {p: sorted(enabled[p]) for p in reached}


# -------------------------------------------------------------------- plan


def lanes(pkgs, os_name, layout):
    spec = LAYOUTS[layout][os_name]
    claimed = {p for _, members, _, _ in spec if members for p in members}
    out = []
    for name, members, slices, doctests in spec:
        members = sorted(members or (set(pkgs) - claimed))
        out.append({"name": name, "packages": members, "slices": slices, "doctests": doctests})
    return out


def reconcile(pkgs, control, lane):
    """Return (features, problems) restoring the control feature set on every reached package."""
    selected = set(lane["packages"])
    extra = set()
    for _ in range(len(pkgs) + 1):
        got = resolve(pkgs, selected, sorted(extra))
        missing = {(p, f) for p, fs in got.items() for f in set(control.get(p, [])) - set(fs)}
        surplus = {(p, f) for p, fs in got.items() for f in set(fs) - set(control.get(p, []))}
        if surplus:
            return sorted(extra), [f"{p} gains {f} absent from --workspace" for p, f in sorted(surplus)]
        if not missing:
            return sorted(extra), []
        problems = []
        for p, f in sorted(missing):
            carriers = [m for m in selected if m == p or any(p in pkgs[m]["edges"][k] for k in ("normal", "dev", "build"))]
            if carriers:
                extra.add((p, f))
            else:
                problems.append(f"{p}/{f} missing and no selected member is {p} or depends on it directly")
        if problems:
            return sorted(extra), problems
    return sorted(extra), ["feature reconciliation did not converge"]


def selector(pkgs, lane, features):
    kinds = {k for p in lane["packages"] for k, _ in pkgs[p]["targets"]}
    args = [a for p in lane["packages"] for a in ("-p", p)]
    # cargo rejects --test '*' when no selected package has a test target.
    args += (["--lib"] if "lib" in kinds else []) + (["--bins"] if "bin" in kinds else []) + (["--test", "*"] if "test" in kinds else [])
    if features:
        args += ["--features", ",".join(f"{p}/{f}" for p, f in features)]
    return args


def plan(os_name, layout):
    pkgs = load_workspace()
    control = resolve(pkgs, set(pkgs))
    result, problems = [], []
    owner = {}
    for lane in lanes(pkgs, os_name, layout):
        features, issues = reconcile(pkgs, control, lane)
        problems += [f"{lane['name']}: {i}" for i in issues]
        lane["features"] = [f"{p}/{f}" for p, f in features]
        lane["cargo"] = selector(pkgs, lane, features)
        for p in lane["packages"]:
            for kind, name in pkgs[p]["targets"]:
                if (p, kind, name) in owner:
                    problems.append(f"{p} {kind} {name} in lanes {owner[(p, kind, name)]} and {lane['name']}")
                owner[(p, kind, name)] = lane["name"]
        result.append(lane)
    for p in pkgs:
        for kind, name in pkgs[p]["targets"]:
            if (p, kind, name) not in owner:
                problems.append(f"{p} {kind} {name} in no lane")
    if not any(lane["doctests"] for lane in result) and os_name == "linux":
        problems.append("no Linux lane runs doctests")
    return {"os": os_name, "layout": layout, "control_features": {p: f for p, f in control.items() if f}, "lanes": result,
            "targets": len(owner), "problems": problems}


def find_lane(os_name, lane_name, layout):
    p = plan(os_name, layout)
    if p["problems"]:
        sys.exit("plan problems:\n  " + "\n  ".join(p["problems"]))
    for lane in p["lanes"]:
        if lane["name"] == lane_name:
            return lane
    sys.exit(f"no lane {lane_name} in {layout}/{os_name}: {[l['name'] for l in p['lanes']]}")


# --------------------------------------------------------------- CI steps


def cargo_json(args, path):
    os.makedirs(OUT, exist_ok=True)
    cmd = ["cargo", "test", "--no-run", *args, *PROFILE, "--timings", "--message-format=json-render-diagnostics"]
    print("+ " + " ".join(cmd) + f" > {path}", flush=True)
    with open(path, "wb") as out:
        subprocess.run(cmd, stdout=out, check=True, cwd=ROOT)


def warm_tests():
    spec = importlib.util.spec_from_file_location("warm_tests", os.path.join(ROOT, "scripts", "warm-tests.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def ci_build(os_name, lane_name, slice_k, layout):
    lane = find_lane(os_name, lane_name, layout)
    if not 1 <= slice_k <= lane["slices"]:
        sys.exit(f"slice {slice_k} outside 1..{lane['slices']} of {layout}/{os_name}/{lane_name}")
    nextest = (["--partition", f"slice:{slice_k}/{lane['slices']}"] if lane["slices"] > 1 else []) + lane["cargo"]
    print(f"WARM-PARTITION: layout={layout} lane={os_name}/{lane_name} slice={slice_k}/{lane['slices']} "
          f"features={','.join(lane['features']) or '-'}", flush=True)
    wt = warm_tests()
    os.makedirs(wt.TEMP, exist_ok=True)
    tasks = [wt.Task("omp", wt.install_omp), wt.Task("netd", wt.fetch_netd)]
    if not wt.WINDOWS:
        tasks.insert(0, wt.Task("linux-runtime", wt.install_linux_runtime))
    for task in tasks:
        task.start()
    started = wt.time.monotonic()
    cargo_json(lane["cargo"], os.path.join(OUT, f"{os_name}-{lane_name}-{slice_k}.jsonl"))
    wt.mark(f"cargo test --no-run ({lane_name})", started)
    started = wt.time.monotonic()
    wt.run(["cargo", "build", "-p", "omgui-sandbox-stub", *PROFILE])
    stub = os.path.join(wt.TEMP, f"omgui-sandbox-stub{wt.EXE}")
    wt.shutil.copy2(os.path.join(ROOT, "target", "ci", f"omgui-sandbox-stub{wt.EXE}"), stub)
    wt.mark("sandbox stub", started)
    started = wt.time.monotonic()
    failed = []
    for task in tasks:
        task.join()
        print(f"::group::{task.name} ({task.seconds:.1f}s{', FAILED' if task.error else ''})")
        print("\n".join(task.log))
        print("::endgroup::", flush=True)
        if task.error:
            print(f"::error::{task.name}: {task.error}", flush=True)
            failed.append(task.name)
    wt.mark("runtime join wait", started)
    if failed:
        sys.exit(1)
    results = {task.name: task.result for task in tasks}
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
        env.write(f"OMGUI_NETD={results['netd']['path']}\nOMGUI_SANDBOX_STUB={stub}\n")
        env.write(f"WARM_PARTITION_ARGS={shlex.join(nextest)}\n")
        if wt.WINDOWS:
            env.write("ICED_TEST_BACKEND=tiny-skia\n")
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as path:
        path.write(results["omp"]["path"] + "\n")


# ------------------------------------------------------------------ verify


def records(path):
    """Cargo JSON lines -> ({signature: record}, build succeeded). Paths are reduced to their part under target/."""
    def rel(p):
        p = p.replace("\\", "/")
        return p.split("/target/", 1)[-1] if "/target/" in p else p
    out, finished = {}, False
    for line in open(path, encoding="utf-8", errors="replace"):
        if not line.startswith("{"):
            continue
        r = json.loads(line)
        if r.get("reason") == "build-finished":
            finished = r.get("success") is True
            continue
        if r.get("reason") == "compiler-artifact":
            t = r["target"]
            sig = ("artifact", r["package_id"], tuple(t["kind"]), tuple(t["crate_types"]), t["name"],
                   json.dumps(r["profile"], sort_keys=True), tuple(sorted(r["features"])),
                   tuple(sorted(rel(f) for f in r["filenames"])), rel(r["executable"] or ""))
        elif r.get("reason") == "build-script-executed":
            sig = ("build-script", r["package_id"], rel(r["out_dir"]), tuple(r.get("cfgs", [])),
                   tuple(map(tuple, r.get("env", []))), tuple(r.get("linked_libs", [])))
        else:
            continue
        out[sig] = r
    return out, finished


def verify(control_path, lane_paths):
    control, finished = records(control_path)
    problems, covered, dirty = [], set(), {}
    if not finished:
        problems.append(f"{os.path.basename(control_path)}: no successful build-finished record")
    by_unit = collections.defaultdict(set)
    for sig in control:
        by_unit[sig[:6] if sig[0] == "artifact" else sig[:2]].add(sig)
    for path in lane_paths:
        lane, finished = records(path)
        if not finished:
            problems.append(f"{os.path.basename(path)}: no successful build-finished record")
        dirty[path] = sum(1 for r in lane.values() if r.get("fresh") is False)
        for sig, r in lane.items():
            if sig in control:
                covered.add(sig)
                continue
            near = by_unit.get(sig[:6] if sig[0] == "artifact" else sig[:2], set())
            what = "features/hash drift" if near else "unit absent from --workspace control"
            problems.append(f"{os.path.basename(path)}: {what}: {sig[1]} {sig[2:5] if sig[0] == 'artifact' else sig[2]}"
                            + (f"\n    lane features {list(sig[6])} files {list(sig[7])}"
                               f"\n    control {[(list(s[6]), list(s[7])) for s in near]}" if near and sig[0] == "artifact" else ""))
    tests = {s for s, r in control.items() if s[0] == "artifact" and r["profile"]["test"]}
    if not tests:
        problems.append(f"{os.path.basename(control_path)}: control holds no test executables")
    for sig in sorted(tests - covered):
        problems.append(f"control test executable no lane builds: {sig[1]} {sig[4]} {sig[2]}")
    print(f"control: {len(control)} records, {len(tests)} test executables; lanes cover {len(tests & covered)}")
    for path, n in dirty.items():
        print(f"{os.path.basename(path)}: {n} units compiled (not fresh)")
    for p in problems:
        print("DRIFT " + p)
    print("verify: " + ("FAIL" if problems else "OK"))
    return 1 if problems else 0


def verify_plan(os_name, directory, layout):
    """verify() over exactly the files the plan's lanes and slices must have produced."""
    p = plan(os_name, layout)
    if p["problems"]:
        sys.exit("plan problems:\n  " + "\n  ".join(p["problems"]))
    want = [f"{os_name}-{lane['name']}-{k}.jsonl" for lane in p["lanes"] for k in range(1, lane["slices"] + 1)]
    control = f"{os_name}-control.jsonl"
    have = {f for f in os.listdir(directory) if f.endswith(".jsonl")} if os.path.isdir(directory) else set()
    missing, extra = sorted({control, *want} - have), sorted(have - {control, *want})
    print(f"verify-plan {layout}/{os_name}: expecting {control} + {want}")
    if missing or extra:
        print(f"verify: FAIL (missing {missing}, unexpected {extra})")
        return 1
    return verify(os.path.join(directory, control), [os.path.join(directory, f) for f in want])


# ------------------------------------------------------------------- model


def gh(*args, binary=False):
    proc = subprocess.run(["gh", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=ROOT)
    if proc.returncode:
        raise RuntimeError(f"gh {' '.join(args)}: {proc.stderr.decode(errors='replace').strip()}")
    return proc.stdout if binary else proc.stdout.decode()


PASS = re.compile(r"\sPASS\s*\[\s*([\d.]+)s\]\s+(?:\(\s*\d+/\d+\)\s+)?(\S+)\s+\S+")


def measurements(run_id, repo):
    """Per-OS unit compile seconds {(package, target-label): s} and test seconds {binary-id: (sum, max)}."""
    work = tempfile.mkdtemp(prefix="warm-partition-")
    jobs = json.loads(gh("api", f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100"))["jobs"]
    units = collections.defaultdict(lambda: collections.defaultdict(list))
    tests = collections.defaultdict(lambda: collections.defaultdict(lambda: [0.0, 0.0]))
    for os_name in ("linux", "windows"):
        for variant in ("lib", "rest"):
            d = os.path.join(work, f"{os_name}-{variant}")
            gh("run", "download", str(run_id), "-R", repo, "-n", f"cargo-build-timings-{os_name}-{variant}-1", "-D", d)
            html = open(os.path.join(d, "cargo-timing.html"), encoding="utf-8").read()
            for u in json.loads(re.search(r"const UNIT_DATA = (\[.*?\]);\n", html, re.S).group(1)):
                units[os_name][(u["name"], u["target"].strip())].append(u["duration"])
        # Production test jobs only (remote-video runs in its own warm lane either way).
        for job in jobs:
            if job["name"].startswith(f"{os_name} / test ("):
                step = None
                for line in gh("api", f"repos/{repo}/actions/jobs/{job['id']}/logs").splitlines():
                    if "remote-video.tar.zst" in line:
                        step = "remote-video"
                    m = PASS.search(line)
                    if m and step != "remote-video":
                        t = tests[os_name][m.group(2)]
                        t[0] += float(m.group(1))
                        t[1] = max(t[1], float(m.group(1)))
    return ({o: {k: sum(v) / len(v) for k, v in u.items()} for o, u in units.items()}, tests)


def changed_packages(pkgs, seed_sha):
    names = subprocess.run(["git", "diff", "--name-only", "--no-renames", seed_sha, "HEAD"], stdout=subprocess.PIPE,
                           check=True, cwd=ROOT, text=True).stdout.split()
    changed = set()
    for name in names:
        path = os.path.join(ROOT, name)
        for p, info in pkgs.items():
            if path.startswith(info["dir"] + os.sep):
                changed.add(p)
        if name in ("Cargo.lock", "Cargo.toml") or name.startswith(".cargo/"):
            return set(pkgs)
    dirty = set(changed)
    while True:
        more = {p for p in pkgs if p not in dirty and any(d in dirty for d in pkgs[p]["edges"]["normal"])}
        if not more:
            return dirty
        dirty |= more


def simulate(pkgs, units, lane_pkgs, dirty, jobs=4, rmeta=0.6):
    """List-schedule the lane's first-party units on `jobs` slots.

    Library units start their dependents' compile at `rmeta` of their duration
    (pipelining); test/bin units wait for full rlibs (link). Units of clean
    packages cost 0 (seed-fresh); third-party units are fresh in both arms.
    """
    tasks = {}
    roots = set()
    for p in lane_pkgs:
        deps = set(pkgs[p]["edges"]["normal"]) | set(pkgs[p]["edges"]["dev"])
        for kind, name in pkgs[p]["targets"]:
            label = f'{name} "{kind}" (test)'
            tasks[("T", p, label)] = (units.get((p, label), 0.0) if p in dirty else 0.0,
                                      sorted(deps | ({p} if kind != "lib" and any(k == "lib" for k, _ in pkgs[p]["targets"]) else set())))
            roots |= set(tasks[("T", p, label)][1])
    seen, stack = set(), list(roots)
    while stack:
        p = stack.pop()
        if p in seen:
            continue
        seen.add(p)
        stack += list(pkgs[p]["edges"]["normal"])
        tasks[("L", p)] = (units.get((p, ""), 0.0) if p in dirty else 0.0, sorted(pkgs[p]["edges"]["normal"]))
    done, slots = {}, [0.0] * jobs
    pending = set(tasks)
    while pending:
        best = None
        for k in pending:
            deps = [("L", d) for d in tasks[k][1]]
            if all(d in done for d in deps):
                r = max([done[d] - tasks[d][0] * (1 - (rmeta if k[0] == "L" else 1.0)) for d in deps] or [0.0])
                cand = (r, -tasks[k][0], k)
                best = cand if best is None or cand < best else best
        ready, _, k = best
        if tasks[k][0]:
            i = min(range(jobs), key=slots.__getitem__)
            start = max(slots[i], ready)
            slots[i] = start + tasks[k][0]
        else:
            start = ready
        done[k] = start + tasks[k][0]
        pending.discard(k)
    return max(done.values(), default=0.0), sum(t[0] for t in tasks.values())


def model(run_id, repo, seed_sha, layouts, threads=4):
    pkgs = load_workspace()
    units, tests = measurements(run_id, repo)
    dirty = changed_packages(pkgs, seed_sha) if seed_sha else set(pkgs)
    print(f"run {run_id}; dirty packages ({len(dirty)}): {', '.join(sorted(dirty))}")
    arms = [("control", {o: [{"name": "workspace", "packages": sorted(pkgs), "slices": s}] for o, s in (("linux", 2), ("windows", 4))})]
    arms += [(l, {o: lanes(pkgs, o, l) for o in ("linux", "windows")}) for l in layouts]
    for arm, by_os in arms:
        for os_name, ls in by_os.items():
            cells, jobs_n, worst = [], 0, 0.0
            for lane in ls:
                compile_s, cpu = simulate(pkgs, units[os_name], lane["packages"], dirty)
                ids = [(b, v) for b, v in tests[os_name].items() if b.split("::")[0] in lane["packages"]]
                total = sum(v[0] for _, v in ids)
                test_s = max(total / lane["slices"] / threads, max([v[1] for _, v in ids] or [0.0]))
                worst = max(worst, compile_s + test_s)
                jobs_n += lane["slices"]
                cells.append(f"{lane['name']}x{lane['slices']} compile {compile_s:.0f}s (cpu {cpu:.0f}) + tests {test_s:.0f}s")
            print(f"{arm:8} {os_name:8} jobs {jobs_n}  worst lane {worst:.0f}s  | " + " | ".join(cells))


# -------------------------------------------------------------------- main


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("plan")
    a.add_argument("--os", choices=["linux", "windows"], action="append")
    a.add_argument("--layout", choices=sorted(LAYOUTS), default="v1")
    a.add_argument("--json", action="store_true")
    a = sub.add_parser("build")
    a.add_argument("os", choices=["linux", "windows"])
    a.add_argument("lane")
    a.add_argument("slice", type=int)
    a.add_argument("--layout", choices=sorted(LAYOUTS), default="v1")
    a = sub.add_parser("control")
    a.add_argument("os", choices=["linux", "windows"])
    a = sub.add_parser("verify")
    a.add_argument("--control", required=True)
    a.add_argument("lanes", nargs="+")
    a = sub.add_parser("verify-plan")
    a.add_argument("os", choices=["linux", "windows"])
    a.add_argument("--dir", required=True)
    a.add_argument("--layout", choices=sorted(LAYOUTS), default="v1")
    a = sub.add_parser("model")
    a.add_argument("--run", required=True)
    a.add_argument("--repo", default="MrGreenGaming14/omp-gui")
    a.add_argument("--seed-sha")
    a.add_argument("--layout", choices=sorted(LAYOUTS), action="append")
    args = ap.parse_args()

    if args.cmd == "plan":
        plans = [plan(o, args.layout) for o in (args.os or ["linux", "windows"])]
        if args.json:
            print(json.dumps(plans, indent=2))
        else:
            for p in plans:
                print(f"{p['os']} {p['layout']}: {p['targets']} targets; --workspace first-party features {p['control_features']}")
                for lane in p["lanes"]:
                    print(f"  {lane['name']} x{lane['slices']}{' + doctests' if lane['doctests'] else ''}: cargo test {' '.join(lane['cargo'])}")
                for problem in p["problems"]:
                    print(f"  PROBLEM {problem}")
        sys.exit(1 if any(p["problems"] for p in plans) else 0)
    if args.cmd == "build":
        ci_build(args.os, args.lane, args.slice, args.layout)
    elif args.cmd == "control":
        cargo_json(["--workspace", "--lib", "--bins", "--test", "*"], os.path.join(OUT, f"{args.os}-control.jsonl"))
    elif args.cmd == "verify":
        sys.exit(verify(args.control, args.lanes))
    elif args.cmd == "verify-plan":
        sys.exit(verify_plan(args.os, args.dir, args.layout))
    elif args.cmd == "model":
        model(args.run, args.repo, args.seed_sha, args.layout or ["v1", "v2"])


if __name__ == "__main__":
    main()
