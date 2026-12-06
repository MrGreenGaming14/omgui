#!/usr/bin/env python3
"""Negative freshness sentinel for warm Cargo seeds (hosted runners only; stdlib only).

The oracle does not trust the restore's own bookkeeping or any test name. It derives
the changed set independently from git (`git diff --no-renames <product_sha>` against
the worktree, plus every untracked file outside target/), then checks cargo's own
`--message-format=json` stream against rustc's dep-info files:

  I1  no fresh workspace unit references a changed, deleted or missing workspace path;
  I2  every planted mutation is referenced by at least one rebuilt unit;
  I3  a workspace build script whose inputs changed was re-run (invoked.timestamp);
      without rerun-if-changed lines, its inputs are every file of its package;
  I4  every rebuilt unit's outputs were written by this build;
  I5  at least one workspace unit was fresh (the seed was really used).

Planted mutations (`mutate`, before warm-target restores the seed) live in integration
test targets so the rebuild stays small:

  edit      committed comment edit of a test target source
  worktree  uncommitted edit of another test target, mtime forced to the seed's T0
  rename    committed rename of an include_str!/include_bytes! fixture + its literal
  sabotage  committed edit; `sabotage` re-dates it T0 after the restore, so cargo
            treats a changed source as fresh: the oracle MUST flag exactly it
  delete    a second fixture, deleted after a clean build: cargo MUST fail on it
  probe     (--build-script-probe) delete a non-source file of a package whose build
            script prints no rerun-if-changed; I3 then requires that script to re-run

Typical job (see the seed_guard post on the board):
  mutate --seed-sha S --plan P          # before warm-target restore
  sabotage --plan P
  check --plan P --expect-stale -- cargo test ... --no-run   # must flag only `sabotage`
  unsabotage --plan P
  check --plan P -- cargo test ... --no-run                  # must pass
  expect-fail --plan P -- cargo test ... --no-run            # deleted input must fail
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path

T0 = 946684800  # warm-target.py's seed source date
INCLUDE = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"\s*\)')
HASH = re.compile(r"[0-9a-f]{16}")
SLACK = 2.0  # seconds of mtime granularity / clock slack when comparing to the build start
WINDOWS = os.name == "nt"


def log(msg: str) -> None:
    print(msg, flush=True)


def git(root: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, text=True).stdout


def key(path: str | Path) -> str:
    return os.path.normcase(os.path.normpath(str(path)))


def rel(root: Path, path: str | Path) -> str | None:
    """Workspace-relative posix path, or None if outside the workspace or in target/."""
    p = Path(path)
    if not p.is_absolute():
        p = root / p
    try:
        r = Path(os.path.relpath(os.path.normpath(p), root))
    except ValueError:  # other drive
        return None
    parts = r.parts
    if not parts or parts[0] in ("..", "target", ".git"):
        return None
    return r.as_posix()


def ensure_commit(root: Path, sha: str) -> None:
    if subprocess.run(["git", "-C", str(root), "cat-file", "-e", f"{sha}^{{commit}}"], capture_output=True).returncode:
        git(root, "fetch", "--no-tags", "--depth=1", "origin", sha)


def changed_set(root: Path, sha: str) -> tuple[set[str], set[str]]:
    """(changed-or-new, deleted) workspace paths relative to the product commit."""
    ensure_commit(root, sha)
    changed, deleted = set(), set()
    out = git(root, "diff", "--no-renames", "--name-status", "-z", sha, "--").split("\0")
    for status, path in zip(out[0::2], out[1::2]):
        (deleted if status.startswith("D") else changed).add(path)
    for path in git(root, "ls-files", "--others", "-z").split("\0"):
        if path and rel(root, path) and not path.startswith(".warm-"):
            changed.add(path)
    return changed, deleted


# ---------------------------------------------------------------- dep-info


def parse_depinfo(text: str) -> dict[str, list[str]]:
    """rustc/cargo Makefile dep-info: {target: [deps]} for rules with dependencies."""
    rules: dict[str, list[str]] = {}
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        target, sep, deps = line.partition(": ")
        if not sep:
            continue
        toks = [t.replace("\\ ", " ") for t in re.split(r"(?<!\\) ", deps.strip()) if t]
        if toks:
            rules.setdefault(target.replace("\\ ", " "), []).extend(toks)
    return rules


def depinfo_index(root: Path, target_dir: Path) -> dict[str, list[str]]:
    """Every dep-info rule under target_dir, keyed by normalized output path."""
    index: dict[str, list[str]] = {}
    for dirpath, _, files in os.walk(target_dir):
        for name in files:
            if not name.endswith(".d"):
                continue
            try:
                rules = parse_depinfo(Path(dirpath, name).read_text(encoding="utf-8", errors="replace"))
            except OSError:
                continue
            for target, deps in rules.items():
                t = Path(target)
                if not t.is_absolute():
                    t = root / t
                index.setdefault(key(t), []).extend(deps)
    return index


def unit_deps(index: dict[str, list[str]], filenames: list[str]) -> list[str] | None:
    deps: list[str] = []
    found = False
    for f in filenames:
        if key(f) in index:
            deps += index[key(f)]
            found = True
    if found:
        return deps
    # Hardlinked names (build-script-build) are not rule targets: fall back to rules in the
    # same unit-specific directory that carry the same metadata hash.
    for f in filenames:
        p = Path(f)
        m = HASH.search(p.name) or HASH.search(p.parent.name) or HASH.search(p.parent.parent.name)
        if not m:
            continue
        d = key(p.parent)
        for t, ds in index.items():
            if os.path.dirname(t) == d and m.group(0) in os.path.basename(t):
                deps += ds
                found = True
    return deps if found else None


def package_root(package_id: str) -> Path | None:
    """Local root of a path package from either package-id format, else None."""
    m = re.search(r"path\+(file://[^#)\s]+)", package_id)
    if not m:
        return None
    url = urllib.parse.urlparse(m.group(1))
    return Path(urllib.request.url2pathname(url.path))


def build_script_inputs(run_dir: Path, pkg: Path, root: Path) -> list[str] | None:
    """rerun-if-changed paths (workspace-relative); None = no lines, i.e. package scan."""
    out = run_dir / "output"
    if not out.exists():
        return None
    paths = []
    for line in out.read_text(encoding="utf-8", errors="replace").splitlines():
        for prefix in ("cargo:rerun-if-changed=", "cargo::rerun-if-changed="):
            if line.startswith(prefix):
                r = rel(root, pkg / line[len(prefix):])
                if r:
                    paths.append(r)
    return paths or None


# ---------------------------------------------------------------- oracle


def unit_mtime(filenames: list[str]) -> float | None:
    times = [Path(f).stat().st_mtime for f in filenames if Path(f).exists()]
    return min(times) if times else None


def oracle(root: Path, target_dir: Path, messages: list[dict], since: float, planted_at: float, sha: str,
           planted: dict[str, str], expect_stale: set[str], probe: str | None = None) -> list[str]:
    """Return violations. Units whose outputs predate `planted_at` came from the seed;
    `since` is the start of this cargo invocation; `planted` paths must be read by units
    built in this job (path -> mutation kind)."""
    changed, deleted = changed_set(root, sha)
    dirty = changed | deleted
    index = depinfo_index(root, target_dir)
    violations: list[str] = []
    stale_hits: set[str] = set()
    job_refs: set[str] = set()
    probe_seen = False
    fresh_ws = rebuilt_ws = 0
    for m in messages:
        if m.get("reason") == "compiler-artifact":
            pkg = package_root(m.get("package_id", ""))
            if pkg is None:
                continue
            name = f"{m['package_id'].rsplit('/', 1)[-1]} {'/'.join(m['target']['kind'])}:{m['target']['name']}"
            deps = unit_deps(index, m.get("filenames", []))
            if deps is None:
                violations.append(f"I1 unverifiable: no dep-info for {name} {m.get('filenames')}")
                continue
            refs = {r for r in (rel(root, d) for d in deps) if r}
            built = unit_mtime(m.get("filenames", []))
            from_seed = built is None or built < planted_at - SLACK
            if m.get("fresh"):
                fresh_ws += from_seed
                bad = sorted(r for r in refs if (from_seed and r in dirty) or not (root / r).exists())
                for r in bad:
                    if r in expect_stale:
                        stale_hits.add(r)
                    else:
                        violations.append(f"I1 stale: fresh {name} reads changed/missing {r}")
            else:
                rebuilt_ws += 1
                for f in m.get("filenames", []):
                    if Path(f).exists() and Path(f).stat().st_mtime < since - SLACK:
                        violations.append(f"I4 {name} rebuilt but {f} predates the build")
            if not from_seed:
                job_refs |= refs
        elif m.get("reason") == "build-script-executed":
            pkg = package_root(m.get("package_id", ""))
            if pkg is None or not m.get("out_dir"):
                continue
            unit_dir = Path(m["out_dir"]).parent
            # New build-dir layout: build/<pkg>/<hash>/{out,run}; old: build/<pkg>-<hash>/{out,output}.
            run_dir = unit_dir / "run" if (unit_dir / "run").is_dir() else unit_dir
            stamp = run_dir / "invoked.timestamp"
            inputs = build_script_inputs(run_dir, pkg, root)
            prefix = rel(root, pkg)
            if probe and prefix and probe.startswith(prefix + "/"):
                probe_seen = True
            if inputs is None:
                hit = sorted(p for p in dirty if prefix is not None and (p + "/").startswith(prefix + "/"))
            else:
                hit = sorted(p for p in dirty for i in inputs if p == i or p.startswith(i.rstrip("/") + "/"))
            if hit:
                if not stamp.exists():
                    violations.append(f"I3 unverifiable: {stamp} missing for {m['package_id']}")
                elif stamp.stat().st_mtime < planted_at - SLACK:
                    violations.append(f"I3 build script of {m['package_id']} not re-run though {hit[:5]} changed")
    if probe and not probe_seen:
        violations.append(f"I3 probe {probe}: its package's build script did not report in this build")
    for path, kind in sorted(planted.items()):
        if path not in job_refs and path not in expect_stale:
            violations.append(f"I2 planted {kind} {path} is not read by any unit built in this job")
    for path in sorted(expect_stale - stale_hits):
        violations.append(f"negative control: sabotaged {path} was not detected as stale")
    if fresh_ws == 0:
        violations.append("I5 no seed-built workspace unit was fresh: the seed was not used")
    log(f"sentinel: {fresh_ws} fresh seed units / {rebuilt_ws} rebuilt workspace units; "
        f"{len(changed)} changed, {len(deleted)} deleted paths since {sha[:12]}; stale detected {sorted(stale_hits)}")
    return violations


def run_cargo(cmd: list[str], log_path: Path) -> tuple[int, list[dict], str]:
    cmd = list(cmd)
    if not any(a.startswith("--message-format") for a in cmd):
        cmd.insert(cmd.index("--") if "--" in cmd else len(cmd), "--message-format=json-render-diagnostics")
    log("+ " + " ".join(cmd))
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                          env=dict(os.environ, CARGO_TERM_COLOR="never"))
    log_path.write_text(proc.stdout, encoding="utf-8")
    sys.stderr.write(proc.stderr[-20000:])
    msgs = []
    for line in proc.stdout.splitlines():
        if line.startswith("{"):
            try:
                msgs.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return proc.returncode, msgs, proc.stderr


# ---------------------------------------------------------------- mutations


def test_targets(root: Path) -> list[Path]:
    """Auto-discovered integration test files of plain workspace packages, smallest first."""
    out = []
    for manifest in sorted(root.glob("crates/*/Cargo.toml")):
        text = manifest.read_text(encoding="utf-8")
        if any(s in text for s in ("[[test]]", "autotests", "required-features")):
            continue
        out += [p for p in (manifest.parent / "tests").glob("*.rs") if p.is_file()]
    return sorted(out, key=lambda p: (p.stat().st_size, p.as_posix()))


def single_fixtures(root: Path, sources: list[Path]) -> list[tuple[Path, Path, str]]:
    """(fixture, referrer, literal) for non-.rs fixtures included from exactly one file."""
    refs: dict[str, list[tuple[Path, str]]] = {}
    for src in sorted(root.glob("crates/**/*.rs")):
        if "target" in src.relative_to(root).parts:
            continue
        for lit in set(INCLUDE.findall(src.read_text(encoding="utf-8", errors="replace"))):
            fx = (src.parent / lit).resolve()
            refs.setdefault(key(fx), []).append((src, lit))
    out = []
    test_set = {key(s) for s in sources}
    for fx_key, users in sorted(refs.items()):
        fx = Path(fx_key)
        if len(users) == 1 and key(users[0][0]) in test_set and fx.suffix != ".rs" and fx.is_file():
            out.append((fx, users[0][0], users[0][1]))
    return out


def append_comment(path: Path, nonce: str) -> None:
    with open(path, "a", encoding="utf-8", newline="\n") as f:
        f.write(f"\n// warm-sentinel {nonce}\n")


def cmd_mutate(a: argparse.Namespace) -> int:
    root = Path(a.root).resolve()
    nonce = a.nonce or str(int(time.time()))
    tests = test_targets(root)
    fixtures = single_fixtures(root, tests)
    if len(fixtures) < 2:
        sys.exit(f"mutate: need two single-referrer fixtures, found {len(fixtures)}")
    (rn_fx, rn_src, rn_lit), (del_fx, del_src, _) = fixtures[0], fixtures[1]
    busy = {key(rn_src), key(del_src)}
    free = [t for t in tests if key(t) not in busy]
    if len(free) < 3:
        sys.exit("mutate: need three more integration test files")
    edit, worktree, sabotage = free[0], free[1], free[2]
    r = lambda p: p.relative_to(root).as_posix()  # noqa: E731
    if not rn_lit.endswith(rn_fx.name):
        sys.exit(f"mutate: include literal {rn_lit!r} does not end in {rn_fx.name}")
    new_fx = rn_fx.with_name(f"warm-sentinel-{nonce}-{rn_fx.name}")
    new_lit = rn_lit[: len(rn_lit) - len(rn_fx.name)] + new_fx.name
    plan = {
        "seed_sha": a.seed_sha, "nonce": nonce, "planted_at": time.time(),
        "edit": r(edit), "worktree": r(worktree), "sabotage": r(sabotage),
        "rename": {"from": r(rn_fx), "to": r(new_fx), "referrer": r(rn_src)},
        "delete": {"path": r(del_fx), "referrer": r(del_src)},
        "probe": None,
    }
    append_comment(edit, nonce)
    append_comment(sabotage, nonce)
    git(root, "mv", r(rn_fx), r(new_fx))
    text = rn_src.read_text(encoding="utf-8")
    rn_src.write_text(text.replace(f'"{rn_lit}"', f'"{new_lit}"'), encoding="utf-8", newline="")
    if a.build_script_probe:
        plan["probe"] = probe_target(root)
        git(root, "rm", "-q", plan["probe"])
    git(root, "add", "-A", "--", "crates")
    git(root, "-c", "user.name=warm-sentinel", "-c", "user.email=warm-sentinel@invalid",
        "commit", "-q", "--no-verify", "-m", f"warm-sentinel {nonce}")
    append_comment(worktree, nonce)
    os.utime(worktree, (T0, T0))
    Path(a.plan).write_text(json.dumps(plan, indent=1), encoding="utf-8")
    log(json.dumps(plan, indent=1))
    return 0


def probe_target(root: Path) -> str:
    """A non-source file of a package whose build script (statically) prints no
    rerun-if-changed on this OS; the oracle confirms scan mode from the script's output."""
    for manifest in sorted(root.glob("crates/*/Cargo.toml")):
        build = manifest.parent / "build.rs"
        if not build.exists():
            continue
        text = build.read_text(encoding="utf-8")
        # omgui/build.rs prints rerun-if-changed only under target_os == "windows".
        windows_only = '== Ok("windows")' in text
        if "rerun-if-changed" in text and (WINDOWS or not windows_only):
            continue
        files = [p for p in git(root, "ls-files", "-z", "--", manifest.parent.relative_to(root).as_posix()).split("\0") if p]
        cands = [p for p in files if not p.endswith((".rs", "Cargo.toml", ".rc")) and "/icons/" not in p
                 and Path(p).name not in text and Path(p).name != ".gitattributes"]
        if cands:
            return sorted(cands)[-1]
    sys.exit("mutate: no package with a scan-mode build script and a deletable non-source file")


def load_plan(a: argparse.Namespace) -> dict:
    return json.loads(Path(a.plan).read_text(encoding="utf-8"))


def cmd_sabotage(a: argparse.Namespace) -> int:
    p = Path(a.root, load_plan(a)["sabotage"])
    when = T0 if a.cmd == "sabotage" else time.time()
    os.utime(p, (when, when))
    log(f"{a.cmd}: {p} mtime {when}")
    return 0


def cmd_check(a: argparse.Namespace) -> int:
    root = Path(a.root).resolve()
    plan = load_plan(a)
    planted = {plan["edit"]: "edit", plan["worktree"]: "worktree", plan["rename"]["to"]: "rename",
               plan["rename"]["referrer"]: "rename-referrer"}
    stale = {plan["sabotage"]} if a.expect_stale else set()
    if not a.expect_stale:
        planted[plan["sabotage"]] = "sabotage(restored)"
    since = time.time()
    code, msgs, _ = run_cargo(a.cargo, Path(a.log))
    if code:
        log(f"::error::warm-sentinel: cargo exited {code}")
        return 1
    violations = oracle(root, root / "target" / a.profile, msgs, since, plan["planted_at"], plan["seed_sha"],
                        planted, stale, plan.get("probe"))
    for v in violations:
        log(f"::error::warm-sentinel: {v}")
    log(f"WARM-SENTINEL: {'FAIL' if violations else 'PASS'} ({'negative control' if a.expect_stale else 'clean'})")
    return 1 if violations else 0


def cmd_expect_fail(a: argparse.Namespace) -> int:
    root = Path(a.root).resolve()
    victim = load_plan(a)["delete"]["path"]
    (root / victim).unlink()
    code, _, err = run_cargo(a.cargo, Path(a.log))
    if code == 0:
        log(f"::error::warm-sentinel: build succeeded although dep-info input {victim} was deleted")
        return 1
    if Path(victim).name not in err + Path(a.log).read_text(encoding="utf-8"):
        log(f"::error::warm-sentinel: cargo failed ({code}) but not on the deleted {victim}")
        return 1
    log(f"WARM-SENTINEL: PASS (deleted {victim} fails the build)")
    return 0


# ---------------------------------------------------------------- local tests (no cargo)


def cmd_unittest(_: argparse.Namespace) -> int:
    import shutil
    import unittest

    class T(unittest.TestCase):
        def setUp(self):
            self.root = Path(tempfile.mkdtemp()).resolve()
            self.addCleanup(shutil.rmtree, self.root, True)
            g = lambda *x: git(self.root, *x)  # noqa: E731
            g("init", "-q")
            for p, t in {"crates/a/src/lib.rs": "x", "crates/a/data.txt": "d", "crates/b/src/lib.rs": "y",
                         "crates/b/LICENSE": "l", "crates/b/build.rs": "fn main(){}"}.items():
                (self.root / p).parent.mkdir(parents=True, exist_ok=True)
                (self.root / p).write_text(t)
            g("add", "-A")
            g("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "seed")
            self.sha = g("rev-parse", "HEAD").strip()
            self.tgt = self.root / "target" / "ci"
            (self.tgt / "deps").mkdir(parents=True)
            # Cargo's new build-dir layout, as on hosted runners: build/<pkg>/<hash>/{out,run}.
            self.unit = self.tgt / "build" / "b" / "0123456789abcdef"
            self.run_dir = self.unit / "run"
            (self.unit / "out").mkdir(parents=True)
            self.run_dir.mkdir()
            (self.run_dir / "output").write_text("")
            (self.run_dir / "invoked.timestamp").write_text("")
            os.utime(self.run_dir / "invoked.timestamp", (T0 + 10, T0 + 10))
            rlib = self.tgt / "deps" / "liba-0123456789abcdef.rlib"
            (self.tgt / "deps" / "a-0123456789abcdef.d").write_text(
                f"{rlib}: crates/a/src/lib.rs crates/a/src/../data.txt\n\ncrates/a/src/lib.rs:\n# env-dep:X=1\n")
            self.rlib = rlib

        def msgs(self, fresh):
            pid = f"path+file://{self.root.as_posix()}/crates/a#0.1.0"
            bid = f"path+file://{self.root.as_posix()}/crates/b#0.1.0"
            return [{"reason": "compiler-artifact", "package_id": pid, "fresh": fresh,
                     "target": {"kind": ["lib"], "name": "a"}, "filenames": [str(self.rlib)]},
                    {"reason": "build-script-executed", "package_id": bid, "out_dir": str(self.unit / "out")}]

        def check(self, fresh, planted=None, stale=frozenset()):
            now = time.time()
            return oracle(self.root, self.tgt, self.msgs(fresh), now, now, self.sha, planted or {}, set(stale))

        def test_clean_fresh_passes(self):
            self.assertEqual(self.check(True), [])

        def test_changed_include_while_fresh_is_stale(self):
            (self.root / "crates/a/data.txt").write_text("changed")
            v = self.check(True)
            self.assertTrue(any("I1 stale" in x and "crates/a/data.txt" in x for x in v), v)

        def test_deleted_input_while_fresh_is_stale(self):
            git(self.root, "rm", "-q", "crates/a/data.txt")
            self.assertTrue(any("I1 stale" in x for x in self.check(True)))

        def test_expected_stale_is_negative_control(self):
            (self.root / "crates/a/data.txt").write_text("changed")
            self.assertEqual([x for x in self.check(True, stale={"crates/a/data.txt"}) if "I5" not in x], [])
            v = self.check(False, stale={"crates/a/data.txt"})
            self.assertTrue(any("negative control" in x for x in v), v)

        def test_planted_not_rebuilt(self):
            v = self.check(True, planted={"crates/a/src/lib.rs": "edit"})
            self.assertTrue(any("I2" in x for x in v), v)

        def test_build_script_scan_mode_deletion(self):
            git(self.root, "rm", "-q", "crates/b/LICENSE")
            v = self.check(True)
            self.assertTrue(any("I3" in x and "crates/b/LICENSE" in x for x in v), v)
            os.utime(self.run_dir / "invoked.timestamp", None)
            self.assertEqual([x for x in self.check(True) if "I3" in x], [])

        def test_build_script_rerun_if_changed_scoped(self):
            (self.run_dir / "output").write_text("cargo:rerun-if-changed=build.rs\n")
            git(self.root, "rm", "-q", "crates/b/LICENSE")
            self.assertEqual([x for x in self.check(True) if "I3" in x], [])

        def test_untracked_counts_as_changed(self):
            (self.root / "crates/a/new.txt").write_text("n")
            changed, _ = changed_set(self.root, self.sha)
            self.assertIn("crates/a/new.txt", changed)

        def test_depinfo_escapes_and_windows_drive(self):
            r = parse_depinfo("D:\\a\\x.rlib: D:\\a\\s\\lib.rs a\\ b.txt\n\nD:\\a\\s\\lib.rs:\n")
            self.assertEqual(r, {"D:\\a\\x.rlib": ["D:\\a\\s\\lib.rs", "a b.txt"]})

        def test_hardlinked_build_script_fallback(self):
            d = self.tgt / "build" / "b-fedcba9876543210"
            d.mkdir(parents=True)
            (d / "build_script_build-fedcba9876543210.d").write_text(
                f"{d / 'build_script_build-fedcba9876543210'}: crates/b/build.rs\n")
            idx = depinfo_index(self.root, self.tgt)
            self.assertEqual(unit_deps(idx, [str(d / "build-script-build")]), ["crates/b/build.rs"])

    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if result.wasSuccessful() else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--root", default=os.environ.get("GITHUB_WORKSPACE", "."))
    sub = p.add_subparsers(dest="cmd", required=True)
    m = sub.add_parser("mutate", help="plant mutations before the restore")
    m.add_argument("--seed-sha", required=True, help="product SHA the seed compiled")
    m.add_argument("--plan", required=True)
    m.add_argument("--nonce", default="")
    m.add_argument("--build-script-probe", action="store_true")
    m.set_defaults(fn=cmd_mutate)
    for name in ("sabotage", "unsabotage"):
        s = sub.add_parser(name, help="re-date the sabotage file T0 / now")
        s.add_argument("--plan", required=True)
        s.set_defaults(fn=cmd_sabotage)
    c = sub.add_parser("check", help="run cargo (JSON) and the oracle")
    c.add_argument("--plan", required=True)
    c.add_argument("--profile", default="ci")
    c.add_argument("--expect-stale", action="store_true", help="negative control: only `sabotage` may be stale")
    c.add_argument("--log", default=str(Path(tempfile.gettempdir(), "warm-sentinel.jsonl")))
    c.add_argument("cargo", nargs=argparse.REMAINDER)
    c.set_defaults(fn=cmd_check)
    e = sub.add_parser("expect-fail", help="delete the planned fixture; cargo must fail on it")
    e.add_argument("--plan", required=True)
    e.add_argument("--log", default=str(Path(tempfile.gettempdir(), "warm-sentinel-delete.jsonl")))
    e.add_argument("cargo", nargs=argparse.REMAINDER)
    e.set_defaults(fn=cmd_expect_fail)
    sub.add_parser("unittest", help="local self-test, no cargo").set_defaults(fn=cmd_unittest)
    a = p.parse_args()
    if getattr(a, "cargo", None) and a.cargo[0] == "--":
        a.cargo = a.cargo[1:]
    if a.cmd in ("check", "expect-fail") and not a.cargo:
        p.error("give the cargo command after --")
    return a.fn(a)


if __name__ == "__main__":
    sys.exit(main())
