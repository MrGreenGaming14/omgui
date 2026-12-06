#!/usr/bin/env python3
"""Equivalence and timing evidence for a warm CI candidate against the production control.

  warm-compare.py CONTROL_RUN CANDIDATE_RUN [--repo OWNER/NAME] [--json report.json] ...

Both arguments are GitHub Actions run IDs of independent runs of the same commit, e.g. the
production `ci.yml` and `warm-candidate.yml` on one pull request event. Everything is read from
the Actions API and the job logs (via `gh api`), never from job names alone:

  * both runs completed green at one attempt, every job success (only publish may be skipped),
    no publish/release job ran, every job checked out the same commit;
  * per OS, the multiset of executed default nextest identities (binary-id, test) is equal, and
    each nextest invocation's PASS lines account for its whole `Summary` (no fail/flaky/timeout);
  * Linux remote-video identities (nextest runs whose step mentions remote-video, or after a
    `WARM-LANE: remote-video` line) are equal and separate from the default set;
  * Linux doctests (`cargo test --doc`): same Doc-tests crates and test identities, all ok;
  * Go: per OS the same `go test -race` package results, `-count=1`, no `(cached)` outcomes; every
    control golangci-lint invocation (args, minor version) is present in the candidate, 0 issues;
  * Hakari: `generate --diff`, `manage-deps --dry-run`, `verify` ran and the hack "works correctly";
  * packaging: `stage-release.sh` staged the same payload per OS at the same profile and the
    `omgui-release-<os>-x64-<attempt>` artifacts exist (optionally downloaded and checksummed);
  * with --seed-sha, every workspace crate changed since the seed was compiled in the candidate
    on each OS (no stale restored units).

Timing: wall from attempt creation (run_started_at for re-runs) to the last job's completion,
queueing, runner seconds per OS (raw and per-job minute-rounded), job counts, critical job.
Cache and fallback lines (actions/cache, setup-go, rust-cache, sccache, `WARM-*:` markers) are
listed per job. Fetched API data and logs are kept under --cache-dir so a report can be
reproduced after GitHub expires the logs. Exit 0: equivalent; 1: a check failed; 2: usage/fetch.
"""
import argparse, concurrent.futures, datetime as dt, json, math, os, re, subprocess, sys
from collections import Counter, defaultdict

TS = re.compile(r"^\ufeff?\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ?")
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
NEXTEST_START = re.compile(r"^\s*Starting (\d+) tests? across (\d+) binar(?:y|ies)")
NEXTEST_STATUS = re.compile(
    r"^\s*(?P<status>PASS|FAIL|FLAKY|SKIP|SIG[A-Z]+|ABORT|TIMEOUT|LEAK|LEAK-FAIL|TRY \d+ [A-Z-]+|"
    r"RETRY \d+/\d+|SLOW|TERMINATING|EXCEEDED|CANCEL) \[\s*(?P<dur>[^\]]*)\]\s+"
    r"(?:\(\s*\d+/\s*\d+\)\s+)?(?P<bin>\S+)\s+(?P<test>\S.*?)\s*$")
NEXTEST_SUMMARY = re.compile(r"^\s*Summary \[\s*([\d.]+)s\]\s+(\d+) tests? run: (\d+) passed(.*)$")
DOC_HEADER = re.compile(r"^\s*Doc-tests (\S+)\s*$")
DOC_TEST = re.compile(r"^test (.+?) \.\.\. (ok|FAILED|ignored)\b")
DOC_RESULT = re.compile(r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored")
GO_RESULT = re.compile(r"^(ok|FAIL|\?)\s+(\S+)(?:\s+(.*))?$")
LINT_RUN = re.compile(r"golangci-lint(?:\.exe)? run\b([^\]\n]*)")
LINT_VERSION = re.compile(r"(?:Installing golangci-lint binary v|golangci-lint has version v?|using ')v?(\d+\.\d+)(?:\.\d+)?")
STAGED = re.compile(r"^staged \(profile=(\w+)\): .*omgui-(\w+)-(\w+)\.tar\.gz\s*$")
PAYLOAD = re.compile(r"^payload: (.+)$")
COMPILING = re.compile(r"^\s*Compiling (\S+) v\S+ \((.+)\)\s*$")
CACHE_LINE = re.compile(
    r"(Cache hit for(?: restore-key)?: \S+|Cache restored from key: \S+|Cache not found for input keys: .+|"
    r"No cache found\b.*|Cache saved with key: \S+|Failed to (?:save|restore)\b.*|"
    r"Restored cache for \S+ from key \S+|sccache: GitHub Actions cache, \S+|"
    r"WARM-[A-Z-]+:.*)")
IMAGE = re.compile(r"^(Image|Version): (\S+)")
PUBLISH_JOB = re.compile(r"\b(publish|nightly|release|attest)\b", re.I)


def ts(s):
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00")) if s else None


class Fetcher:
    def __init__(self, repo, cache_dir, refresh):
        self.repo, self.cache_dir, self.refresh = repo, cache_dir, refresh

    def api(self, path, paginate_key=None):
        if paginate_key:
            items, page = [], 1
            while True:
                data = self.api(f"{path}{'&' if '?' in path else '?'}per_page=100&page={page}")
                items += data[paginate_key]
                if len(data[paginate_key]) < 100 or len(items) >= data.get("total_count", 0):
                    return items
                page += 1
        p = subprocess.run(["gh", "api", "-H", "Accept: application/vnd.github+json", path], capture_output=True, text=True)
        if p.returncode:
            raise SystemExit(f"gh api {path} failed: {p.stderr.strip()}")
        return json.loads(p.stdout)

    def raw(self, path):
        p = subprocess.run(["gh", "api", path], capture_output=True)
        if p.returncode:
            raise SystemExit(f"gh api {path} failed: {p.stderr.decode(errors='replace').strip()}")
        return p.stdout.decode("utf-8", errors="replace")

    def run(self, run_id, attempt):
        base = f"repos/{self.repo}/actions/runs/{run_id}"
        if attempt is None:
            attempt = self.api(base)["run_attempt"]
        d = os.path.join(self.cache_dir, self.repo.replace("/", "_"), f"run-{run_id}-a{attempt}")
        meta = os.path.join(d, "meta.json")
        if not self.refresh and os.path.exists(meta):
            with open(meta) as f:
                m = json.load(f)
        else:
            run = self.api(f"{base}/attempts/{attempt}")
            if run["status"] != "completed":
                raise SystemExit(f"run {run_id} attempt {attempt} is {run['status']}, not completed")
            m = {
                "run": run,
                "jobs": self.api(f"{base}/attempts/{attempt}/jobs", "jobs"),
                "artifacts": self.api(f"{base}/artifacts", "artifacts"),
            }
        os.makedirs(os.path.join(d, "logs"), exist_ok=True)
        logs = {}

        def log(job):
            path = os.path.join(d, "logs", f"{job['id']}.txt")
            if self.refresh or not os.path.exists(path):
                text = self.raw(f"repos/{self.repo}/actions/jobs/{job['id']}/logs")
                with open(path + ".tmp", "w", encoding="utf-8") as f:
                    f.write(text)
                os.replace(path + ".tmp", path)
            with open(path, encoding="utf-8") as f:
                return job["id"], f.read()

        ran = [j for j in m["jobs"] if j["conclusion"] not in ("skipped", None)]
        with concurrent.futures.ThreadPoolExecutor(8) as ex:
            logs = dict(ex.map(log, ran))
        with open(meta + ".tmp", "w") as f:
            json.dump(m, f)
        os.replace(meta + ".tmp", meta)
        return Run(m, logs)


def job_os(job, lines):
    labels = " ".join(job.get("labels") or []).lower()
    for os_name, keys in (("windows", ("windows",)), ("linux", ("ubuntu", "linux")), ("macos", ("macos",))):
        if any(k in labels for k in keys):
            return os_name
    for line in lines[:40]:
        m = IMAGE.match(line)
        if m and m.group(1) == "Image":
            return "windows" if "windows" in m.group(2) else "linux" if "ubuntu" in m.group(2) else m.group(2)
    return "unknown"


class Job:
    """Everything one job log proves."""

    def __init__(self, job, text):
        self.job = job
        self.lines = [ANSI.sub("", TS.sub("", l)) for l in text.splitlines()]
        self.os = job_os(job, self.lines)
        self.image = {}
        self.shas = []
        self.nextest = []      # dicts: lane, cmd, start, statuses, summary
        self.doc = []          # dicts: crates, tests, results
        self.go = []           # dicts: cmd, results
        self.lint = []         # dicts: args, version, clean
        self.hakari = {"cmd": "", "works": False}
        self.staged = []       # (profile, os, arch, payload)
        self.compiled = Counter()
        self.cache = []
        self.compiled_in_test_step = []
        self.errors = []
        self._parse()

    def _parse(self):
        group, in_group, lane_marker, inv, doc, go, lint_version = "", False, None, None, None, None, None
        prev = ""
        for i, line in enumerate(self.lines):
            if i < 40 and (m := IMAGE.match(line)) and m.group(1) not in self.image:
                self.image[m.group(1)] = m.group(2)
            if line.startswith("##[group]Run "):
                group, in_group, lane_marker, doc, go = line[len("##[group]Run "):] + "\n", True, None, None, None
                if inv:
                    self._close_nextest(inv, "step ended before Summary")
                    inv = None
                prev = line
                continue
            if in_group:
                if line.startswith("##[endgroup]"):
                    in_group = False
                    # The runner echoes the script, then `shell:` and `env:`; only the script is the command.
                    group = re.split(r"\nshell: ", group, maxsplit=1)[0] + "\n"
                    for m in LINT_RUN.finditer(group):
                        if "--enable-only" in m.group(1):
                            self.lint.append({"args": sorted(a for a in m.group(1).split() if not a.startswith("--path-mode")),
                                              "version": lint_version, "clean": False})
                    if "--doc" in group and re.search(r"cargo\s+test\b", group):
                        doc = {"cmd": group, "crates": [], "tests": Counter(), "results": [], "current": None}
                        self.doc.append(doc)
                    gocmd = re.search(r"go(?:\.exe)? test\b[^\n]*", group)
                    if gocmd:
                        go = {"cmd": gocmd.group(0), "results": []}
                        self.go.append(go)
                    if re.search(r"cargo\s+hakari\s+verify", group):
                        self.hakari["cmd"] += group
                else:
                    group += line + "\n"
                prev = line
                continue
            if "log -1 --format=%H" in prev and re.fullmatch(r"[0-9a-f]{40}", line.strip()):
                self.shas.append(line.strip())
            prev = line
            if m := re.match(r"^\s*WARM-LANE:\s*(\S+)", line):
                lane_marker = m.group(1)
            if m := CACHE_LINE.search(line):
                self.cache.append(m.group(1).strip())
            if (m := COMPILING.match(line)) and not re.search(r"[\\/]\.cargo[\\/]|[\\/]registry[\\/]|git[\\/]checkouts", m.group(2)):
                self.compiled[m.group(1)] += 1
                if re.search(r"nextest\s+run\b", group):
                    self.compiled_in_test_step.append(m.group(1))
            if m := LINT_VERSION.search(line):
                if "golangci" in line or "using '" in line:
                    lint_version = m.group(1)
            if (m := LINT_RUN.search(line)) and "--enable-only" in line:
                args = sorted(a for a in m.group(1).split() if not a.startswith("--path-mode"))
                self.lint.append({"args": args, "version": lint_version, "clean": False})
            if line.strip() == "0 issues." and self.lint:
                self.lint[-1]["clean"] = True
            if "omgui-workspace-hack works correctly" in line:
                self.hakari["works"] = True
            if m := STAGED.match(line):
                self.staged.append([m.group(1), m.group(2), m.group(3), None])
            elif (m := PAYLOAD.match(line)) and self.staged and self.staged[-1][3] is None:
                self.staged[-1][3] = m.group(1).split()
            # nextest
            if m := NEXTEST_START.match(line):
                if inv:
                    self._close_nextest(inv, "new run before Summary")
                lane = lane_marker or ("remote-video" if "remote-video" in group else "default")
                inv = {"lane": lane, "cmd": group.strip().splitlines()[0] if group else "",
                       "group": group, "start": int(m.group(1)), "statuses": [], "summary": None}
                continue
            if inv:
                if m := NEXTEST_STATUS.match(line):
                    inv["statuses"].append((m.group("status"), m.group("bin"), m.group("test")))
                    continue
                if m := NEXTEST_SUMMARY.match(line):
                    inv["summary"] = {"secs": float(m.group(1)), "run": int(m.group(2)),
                                      "passed": int(m.group(3)), "rest": m.group(4)}
                    self._close_nextest(inv, None)
                    inv = None
                    continue
            if doc:
                if m := DOC_HEADER.match(line):
                    doc["current"] = m.group(1)
                    doc["crates"].append(m.group(1))
                elif m := DOC_TEST.match(line):
                    doc["tests"][(doc["current"], m.group(1), m.group(2))] += 1
                elif m := DOC_RESULT.match(line):
                    doc["results"].append((doc["current"], m.group(1), int(m.group(2)), int(m.group(3))))
            if go and (m := GO_RESULT.match(line)) and "/" in m.group(2):
                go["results"].append((m.group(1), m.group(2), m.group(3) or ""))
        if inv:
            self._close_nextest(inv, "log ended before Summary")

    def _close_nextest(self, inv, error):
        if error:
            inv["error"] = error
        self.nextest.append(inv)


class Run:
    def __init__(self, meta, logs):
        self.run, self.jobs_meta, self.artifacts = meta["run"], meta["jobs"], meta["artifacts"]
        self.jobs = [Job(j, logs[j["id"]]) for j in self.jobs_meta if j["id"] in logs]

    @property
    def label(self):
        r = self.run
        return f"{r['name']} #{r['id']} attempt {r['run_attempt']} ({r['path']}, {r['event']})"

    # -- evidence views --
    def default_tests(self):
        out = defaultdict(Counter)
        for j in self.jobs:
            for inv in j.nextest:
                if inv["lane"] == "default":
                    for s, b, t in inv["statuses"]:
                        if s == "PASS":
                            out[j.os][(b, t)] += 1
        return out

    def lane_tests(self, lane):
        out = defaultdict(Counter)
        for j in self.jobs:
            for inv in j.nextest:
                if inv["lane"] == lane:
                    for s, b, t in inv["statuses"]:
                        if s == "PASS":
                            out[j.os][(b, t)] += 1
        return out

    def lanes(self):
        return sorted({inv["lane"] for j in self.jobs for inv in j.nextest})

    def timing(self):
        r = self.run
        start = ts(r["created_at"]) if r["run_attempt"] == 1 else ts(r["run_started_at"])
        ran = [j for j in self.jobs_meta if j["conclusion"] not in ("skipped", None) and j["started_at"]]
        last = max(ran, key=lambda j: ts(j["completed_at"]))
        first = min(ran, key=lambda j: ts(j["started_at"]))
        per_os = defaultdict(lambda: {"jobs": 0, "seconds": 0.0, "rounded_minutes": 0})
        by_id = {j.job["id"]: j for j in self.jobs}
        queue = []
        for j in ran:
            secs = (ts(j["completed_at"]) - ts(j["started_at"])).total_seconds()
            os_name = by_id[j["id"]].os if j["id"] in by_id else job_os(j, [])
            per_os[os_name]["jobs"] += 1
            per_os[os_name]["seconds"] += secs
            per_os[os_name]["rounded_minutes"] += max(1, math.ceil(secs / 60))
            if j.get("created_at"):
                queue.append(((ts(j["started_at"]) - ts(j["created_at"])).total_seconds(), j["name"]))
        return {
            "start": start.isoformat(), "attempt": r["run_attempt"],
            "first_job_start_s": (ts(first["started_at"]) - start).total_seconds(),
            "wall_s": (ts(last["completed_at"]) - start).total_seconds(),
            "run_updated_wall_s": (ts(r["updated_at"]) - start).total_seconds(),
            "last_job": last["name"], "jobs_total": len(self.jobs_meta), "jobs_ran": len(ran),
            "per_os": dict(per_os),
            "runner_s": sum(v["seconds"] for v in per_os.values()),
            "max_queue": max(queue) if queue else (0, ""),
            "end": ts(last["completed_at"]).isoformat(),
        }


class Report:
    def __init__(self):
        self.checks, self.notes = [], []

    def check(self, ok, name, detail=""):
        self.checks.append({"status": "PASS" if ok else "FAIL", "name": name, "detail": detail})
        return ok

    def warn(self, name, detail):
        self.checks.append({"status": "WARN", "name": name, "detail": detail})

    def note(self, text):
        self.notes.append(text)


def diff_counter(a, b, limit=15):
    missing, extra = a - b, b - a
    def fmt(c):
        items = sorted(c.items())
        s = ", ".join(f"{' '.join(map(str, k)) if isinstance(k, tuple) else k}" + (f" x{n}" if n > 1 else "")
                      for k, n in items[:limit])
        return s + (f", ... (+{len(items) - limit})" if len(items) > limit else "")
    parts = []
    if missing:
        parts.append(f"missing in candidate ({sum(missing.values())}): {fmt(missing)}")
    if extra:
        parts.append(f"extra in candidate ({sum(extra.values())}): {fmt(extra)}")
    return "; ".join(parts)


def check_run_health(rep, who, run, allow_rerun):
    r = run.run
    rep.check(r["status"] == "completed" and r["conclusion"] == "success",
              f"{who}: run green", f"{r['status']}/{r['conclusion']}")
    if r["run_attempt"] != 1:
        (rep.warn if allow_rerun else lambda n, d: rep.check(False, n, d))(
            f"{who}: first attempt", f"run_attempt={r['run_attempt']}: a re-run hides flakes and reuses state")
    carried = [j["name"] for j in run.jobs_meta if j.get("run_attempt", r["run_attempt"]) != r["run_attempt"]]
    if carried:
        rep.warn(f"{who}: every job ran in this attempt", "carried from an earlier attempt: " + ", ".join(carried))
    bad = [f"{j['name']}={j['conclusion']}" for j in run.jobs_meta
           if j["conclusion"] != "success" and not (j["conclusion"] == "skipped" and PUBLISH_JOB.search(j["name"]))]
    rep.check(not bad, f"{who}: every job success (only publish may skip)", ", ".join(bad))
    published = [j["name"] for j in run.jobs_meta if PUBLISH_JOB.search(j["name"]) and j["conclusion"] != "skipped"
                 and not re.search(r"omgui-release|package", j["name"], re.I)]
    rep.check(not published, f"{who}: nothing published", ", ".join(published))
    parse_errors = [f"{j.job['name']}: {inv['error']}" for j in run.jobs for inv in j.nextest if inv.get("error")]
    rep.check(not parse_errors, f"{who}: every nextest run reached its Summary", "; ".join(parse_errors))
    for j in run.jobs:
        for inv in j.nextest:
            if inv.get("error"):
                continue
            s = inv["summary"]
            statuses = Counter(st for st, _, _ in inv["statuses"])
            nonpass = {k: v for k, v in statuses.items() if k not in ("PASS", "SLOW")}
            extra = re.sub(r",\s*\d+ skipped", "", s["rest"]).strip(", ")
            ok = s["run"] == s["passed"] == statuses["PASS"] and not nonpass and not extra
            if not ok:
                rep.check(False, f"{who}: nextest accounting in {j.job['name']} ({inv['lane']})",
                          f"summary run={s['run']} passed={s['passed']} {s['rest']!r}; parsed PASS={statuses['PASS']}; other={nonpass}")


def compare(control, candidate, args):
    rep = Report()
    rep.check(control.run["id"] != candidate.run["id"], "independent runs", "same run ID given twice")
    sha_ok = control.run["head_sha"] == candidate.run["head_sha"]
    if sha_ok:
        rep.check(True, "same head_sha", control.run["head_sha"])
    else:
        (rep.warn if args.allow_sha_mismatch else lambda n, d: rep.check(False, n, d))(
            "same head_sha", f"{control.run['head_sha']} vs {candidate.run['head_sha']}")
    shas = {who: {s for j in run.jobs for s in j.shas} for who, run in (("control", control), ("candidate", candidate))}
    no_sha = [f"{who}:{j.job['name']}" for who, run in (("control", control), ("candidate", candidate))
              for j in run.jobs if not j.shas]
    if no_sha:
        rep.warn("checkout SHA visible in every job", "no checkout in " + ", ".join(no_sha))
    one = len(shas["control"]) == 1 and shas["control"] == shas["candidate"]
    if not one and args.allow_sha_mismatch:
        rep.warn("every job checked out one identical commit", f"control {sorted(shas['control'])} candidate {sorted(shas['candidate'])}")
    else:
        rep.check(one, "every job checked out one identical commit",
                  f"control {sorted(shas['control'])} candidate {sorted(shas['candidate'])}")
    if control.run["event"] != candidate.run["event"]:
        rep.warn("same trigger event", f"{control.run['event']} vs {candidate.run['event']}")
    if control.run["path"] == candidate.run["path"]:
        rep.warn("different workflows", f"both ran {control.run['path']}")
    for who, run in (("control", control), ("candidate", candidate)):
        check_run_health(rep, who, run, args.allow_rerun)

    # Rust nextest default identities per OS.
    ctl, cand = control.default_tests(), candidate.default_tests()
    for os_name in sorted(set(ctl) | set(cand)):
        a, b = ctl.get(os_name, Counter()), cand.get(os_name, Counter())
        dup = {k: v for k, v in b.items() if v > 1 and a.get(k, 0) != v}
        rep.check(a == b and bool(a), f"{os_name}: default Rust PASS multiset equal",
                  f"{sum(a.values())} control / {sum(b.values())} candidate; {diff_counter(a, b)}"
                  + (f"; duplicated in candidate: {len(dup)}" if dup else ""))
    for os_name in ("linux", "windows"):
        if not ctl.get(os_name):
            rep.check(False, f"{os_name}: control executed default Rust tests", "none found in control logs")
    lanes = sorted((set(control.lanes()) | set(candidate.lanes())) - {"default"})
    if "remote-video" not in lanes:
        rep.check(False, "linux: remote-video lane present", "no nextest run mentions remote-video")
    for lane in lanes:
        lc, ld = control.lane_tests(lane), candidate.lane_tests(lane)
        for os_name in sorted(set(lc) | set(ld)):
            a, b = lc.get(os_name, Counter()), ld.get(os_name, Counter())
            rep.check(a == b and bool(a), f"{os_name}: {lane} Rust PASS multiset equal",
                      f"{sum(a.values())} control / {sum(b.values())} candidate; {diff_counter(a, b)}")

    # Doctests.
    def docs(run):
        out = defaultdict(lambda: {"crates": Counter(), "tests": Counter(), "results": [], "runs": 0})
        for j in run.jobs:
            for d in j.doc:
                o = out[j.os]
                o["runs"] += 1
                o["crates"].update(d["crates"])
                o["tests"].update(d["tests"])
                o["results"] += d["results"]
        return out
    dc, dd = docs(control), docs(candidate)
    for os_name in sorted(set(dc) | set(dd)):
        a, b = dc.get(os_name), dd.get(os_name)
        if not a or not b:
            rep.check(False, f"{os_name}: doctests ran in both", f"control runs={a and a['runs']} candidate runs={b and b['runs']}")
            continue
        rep.check(a["crates"] == b["crates"] and bool(a["crates"]), f"{os_name}: doctest crates equal",
                  f"{sum(a['crates'].values())} crates; {diff_counter(a['crates'], b['crates'])}")
        rep.check(a["tests"] == b["tests"], f"{os_name}: doctest identities equal",
                  f"{sum(a['tests'].values())} tests; {diff_counter(a['tests'], b['tests'])}")
        for who, x in (("control", a), ("candidate", b)):
            bad = [r for r in x["results"] if r[1] != "ok" or r[3]] + [t for t in x["tests"] if t[2] == "FAILED"]
            rep.check(not bad and len(x["results"]) == sum(x["crates"].values()),
                      f"{os_name}: {who} doctests all ok", f"{len(x['results'])} results for {sum(x['crates'].values())} crates; {bad[:5]}")
    if "linux" not in dc:
        rep.check(False, "linux: control doctests found", "no `cargo test --doc` in control")

    # Go race tests and lint.
    def go(run):
        out = defaultdict(lambda: {"tests": defaultdict(Counter), "lint": []})
        for j in run.jobs:
            for g in j.go:
                key = " ".join(sorted(f for f in g["cmd"].split() if f.startswith("-") or f.startswith("omgui")))
                for status, pkg, rest in g["results"]:
                    out[j.os]["tests"][key][(status, pkg, "(cached)" in rest)] += 1
            out[j.os]["lint"] += j.lint
        return out
    gc, gd = go(control), go(candidate)
    for os_name in sorted(set(gc) | set(gd)):
        a, b = gc.get(os_name), gd.get(os_name)
        if not a or not b:
            rep.check(False, f"{os_name}: Go evidence in both", "missing")
            continue
        for key, pkgs in a["tests"].items():
            if "-race" not in key:
                continue
            other = b["tests"].get(key)
            rep.check(other is not None and other == pkgs, f"{os_name}: go test {key} package results equal",
                      diff_counter(pkgs, other or Counter()) or f"{sum(pkgs.values())} packages")
        for who, x in (("control", a), ("candidate", b)):
            races = {k: v for k, v in x["tests"].items() if "-race" in k}
            bad = [p for v in races.values() for p in v if p[0] == "FAIL" or p[2]]
            rep.check(bool(races) and not bad and all("-count=1" in k for k in races),
                      f"{os_name}: {who} go race tests fresh and green", f"{list(races)} bad={bad[:5]}")
            unclean = [l for l in x["lint"] if not l["clean"]]
            rep.check(bool(x["lint"]) and not unclean, f"{os_name}: {who} golangci-lint 0 issues",
                      f"{len(x['lint'])} runs, unclean {unclean}")
        want = {(tuple(l["args"]), l["version"]) for l in a["lint"]}
        have = {(tuple(l["args"]), l["version"]) for l in b["lint"]}
        rep.check(want <= have, f"{os_name}: candidate covers control lint invocations",
                  f"missing {sorted(want - have)}; candidate {sorted(have)}")

    # Hakari.
    for who, run in (("control", control), ("candidate", candidate)):
        cmds = "".join(j.hakari["cmd"] for j in run.jobs)
        rep.check(all(c in cmds for c in ("hakari generate --diff", "hakari manage-deps --dry-run", "hakari verify"))
                  and any(j.hakari["works"] for j in run.jobs), f"{who}: Hakari checks ran green")

    # Packaging.
    def staged(run):
        return {(s[1], s[2]): (s[0], s[3]) for j in run.jobs for s in j.staged}
    sc, sd = staged(control), staged(candidate)
    rep.check(bool(sc) and sc == sd and {"linux", "windows"} <= {k[0] for k in sc},
              "packages staged with equal profile and payload per OS", f"control {sc} candidate {sd}")
    def release_artifacts(run):
        att = run.run["run_attempt"]
        return {a["name"]: a for a in run.artifacts if re.fullmatch(rf"omgui-release-\w+-\w+-{att}", a["name"])}
    ac, ad = release_artifacts(control), release_artifacts(candidate)
    rep.check(set(ac) == set(ad) and len(ac) >= 2, "release archive artifacts uploaded",
              f"control {sorted(ac)} candidate {sorted(ad)}")
    for name in sorted(set(ac) & set(ad)):
        expired = [who for who, a in (("control", ac[name]), ("candidate", ad[name])) if a["expired"]]
        size = (ad[name]["size_in_bytes"] - ac[name]["size_in_bytes"]) / max(1, ac[name]["size_in_bytes"])
        rep.note(f"artifact {name}: control {ac[name]['size_in_bytes']} B, candidate {ad[name]['size_in_bytes']} B "
                 f"({size:+.2%}){' expired: ' + ','.join(expired) if expired else ''}")
        if abs(size) > 0.05:
            rep.warn(f"{name} size close to control", f"{size:+.2%}")
    if args.verify_archives:
        verify_archives(rep, args, (("control", control, ac), ("candidate", candidate, ad)))

    # Freshness across the seed delta.
    seed = args.seed_sha
    if not seed:
        found = {m.group(1) for j in candidate.jobs for c in j.cache if (m := re.search(r"seed[-_]sha[=: ]+([0-9a-f]{40})", c))}
        if len(found) == 1:
            seed = found.pop()
            rep.note(f"seed sha {seed} taken from candidate WARM-* log lines")
        elif found:
            rep.check(False, "one seed sha across candidate jobs", ", ".join(sorted(found)))
    if seed:
        args.seed_sha = seed
        check_delta(rep, args, control, candidate, shas["candidate"])
    else:
        rep.warn("seed delta freshness checked", "no --seed-sha and no seed-sha=<sha> WARM-* line in the candidate")
    late = [f"{j.job['name']}: {sorted(set(j.compiled_in_test_step))}" for j in candidate.jobs if j.compiled_in_test_step]
    if late:
        rep.warn("candidate test steps compiled nothing (compile semantics match the build step)", "; ".join(late))

    # Validity hazards.
    images = defaultdict(set)
    for who, run in (("control", control), ("candidate", candidate)):
        for j in run.jobs:
            images[(j.os, who)].add(f"{j.image.get('Image', '?')}@{j.image.get('Version', '?')}")
    for os_name in sorted({k[0] for k in images}):
        a, b = images.get((os_name, "control"), set()), images.get((os_name, "candidate"), set())
        if a != b:
            rep.warn(f"{os_name}: same runner images", f"control {sorted(a)} candidate {sorted(b)}")
    tc, td = control.timing(), candidate.timing()
    overlap = min(ts(tc["end"]), ts(td["end"])) - max(ts(tc["start"]), ts(td["start"]))
    if overlap.total_seconds() > 0:
        rep.warn("runs did not overlap", f"{overlap.total_seconds():.0f}s overlap: shared runner concurrency can inflate queueing")
    for who, t in (("control", tc), ("candidate", td)):
        if t["max_queue"][0] > args.queue_warn:
            rep.warn(f"{who}: queueing below {args.queue_warn}s", f"{t['max_queue'][1]} waited {t['max_queue'][0]:.0f}s")
    return rep, tc, td


def check_delta(rep, args, control, candidate, cand_shas):
    """Every workspace crate whose files changed since the seed must have been compiled per OS."""
    head = next(iter(cand_shas), candidate.run["head_sha"])
    p = subprocess.run(["git", "diff", "--name-only", args.seed_sha, head], capture_output=True, text=True)
    if p.returncode:
        files = [f["filename"] for f in
                 Fetcher(args.repo, args.cache_dir, False).api(f"repos/{args.repo}/compare/{args.seed_sha}...{head}")["files"]]
        rep.note(f"seed delta from GitHub compare API ({len(files)} files; note: capped at 300)")
    else:
        files = p.stdout.split()
    crates = set()
    for f in files:
        m = re.match(r"crates/([^/]+)/(src/|build\.rs|Cargo\.toml|tests/|benches/|examples/)", f)
        if m:
            crates.add(crate_name(m.group(1)))
    rep.note(f"seed delta {args.seed_sha[:12]}..{head[:12]}: {len(files)} files, crates {sorted(crates) or 'none'}")
    if not crates:
        rep.warn("seed delta touches Rust crates", "no crate changed: freshness is not exercised")
        return
    for os_name in ("linux", "windows"):
        jobs = [j for j in candidate.jobs if j.os == os_name and j.compiled]
        built = Counter()
        for j in jobs:
            built.update(j.compiled.keys())
        missing = sorted(c for c in crates if not built[c])
        rep.check(not missing, f"{os_name}: candidate recompiled every changed crate",
                  f"missing {missing}" if missing else f"{sorted(crates)} in {len(jobs)} compiling jobs")
        per_job = [f"{j.job['name']}: {sorted(c for c in crates if not j.compiled[c])}" for j in jobs
                   if any(j.nextest) and any(not j.compiled[c] for c in crates)]
        if per_job:
            rep.warn(f"{os_name}: test jobs compiled every changed crate they test", "; ".join(per_job))


def crate_name(directory):
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", directory, "Cargo.toml")
    try:
        with open(path) as f:
            m = re.search(r'^\s*name\s*=\s*"([^"]+)"', f.read(), re.M)
            return m.group(1) if m else directory
    except OSError:
        return directory


def verify_archives(rep, args, runs):
    import hashlib, tarfile, tempfile
    members = {}
    for who, run, arts in runs:
        for name in sorted(arts):
            with tempfile.TemporaryDirectory() as d:
                p = subprocess.run(["gh", "run", "download", str(run.run["id"]), "-R", args.repo, "-n", name, "-D", d],
                                   capture_output=True, text=True)
                if p.returncode:
                    rep.check(False, f"{who}: download {name}", p.stderr.strip())
                    continue
                for root, _, files in os.walk(d):
                    for fn in files:
                        if fn.endswith(".tar.gz"):
                            path = os.path.join(root, fn)
                            with open(path, "rb") as f:
                                digest = hashlib.sha256(f.read()).hexdigest()
                            with open(path + ".sha256") as f:
                                side = f.read().split()
                            # GNU sha256sum marks the binary-mode filename with '*' on Windows.
                            rep.check(side in ([digest, fn], [digest, "*" + fn]), f"{who}: {fn} matches its sha256 sidecar", f"{side} vs {digest}")
                            with tarfile.open(path) as t:
                                members[(who, fn)] = sorted((m.name, m.mode & 0o111 != 0) for m in t.getmembers())
    for (who, fn), names in members.items():
        if who == "candidate":
            rep.check(members.get(("control", fn)) == names, f"{fn} members equal", f"{names}")


def fmt_s(s):
    return f"{int(s // 60)}m{s % 60:04.1f}s"


def print_report(rep, control, candidate, tc, td, out):
    w = out.write
    w(f"control:   {control.label}\ncandidate: {candidate.label}\n\n")
    w("Timing\n")
    rows = [("wall (creation -> last job)", "wall_s", fmt_s), ("first job start after creation", "first_job_start_s", fmt_s),
            ("run updated_at wall", "run_updated_wall_s", fmt_s), ("runner time", "runner_s", fmt_s),
            ("jobs (ran/total)", None, None), ("attempt", "attempt", str), ("last job", "last_job", str)]
    for title, key, f in rows:
        if key is None:
            a, b = f"{tc['jobs_ran']}/{tc['jobs_total']}", f"{td['jobs_ran']}/{td['jobs_total']}"
        else:
            a, b = f(tc[key]), f(td[key])
        w(f"  {title:32} {a:>24} {b:>24}\n")
    for os_name in sorted(set(tc["per_os"]) | set(td["per_os"])):
        a, b = tc["per_os"].get(os_name, {}), td["per_os"].get(os_name, {})
        fa = f"{a.get('jobs', 0)} jobs {fmt_s(a.get('seconds', 0))} ~{a.get('rounded_minutes', 0)}min"
        fb = f"{b.get('jobs', 0)} jobs {fmt_s(b.get('seconds', 0))} ~{b.get('rounded_minutes', 0)}min"
        w(f"  {'runner ' + os_name:32} {fa:>24} {fb:>24}\n")
    saved = tc["wall_s"] - td["wall_s"]
    w(f"  wall saved: {saved:.0f}s ({saved / tc['wall_s']:.1%}); 30% target {'met' if saved >= 0.3 * tc['wall_s'] else 'NOT met'}; "
      f"180s stretch {'met' if saved >= 180 else 'NOT met'}; candidate wall {td['wall_s']:.0f}s\n")
    w(f"  runner time delta: {td['runner_s'] - tc['runner_s']:+.0f}s ({(td['runner_s'] - tc['runner_s']) / tc['runner_s']:+.1%})\n\n")
    w("Jobs\n")
    for who, run in (("control", control), ("candidate", candidate)):
        for j in sorted(run.jobs_meta, key=lambda j: j["started_at"] or ""):
            if j["conclusion"] == "skipped":
                w(f"  {who:9} {j['name']:44} skipped\n")
                continue
            d = (ts(j["completed_at"]) - ts(j["started_at"])).total_seconds()
            off = (ts(j["started_at"]) - ts(tc["start"] if who == "control" else td["start"])).total_seconds()
            w(f"  {who:9} {j['name']:44} {j['conclusion']:8} +{off:5.0f}s {fmt_s(d):>9}\n")
    w("\nCache / fallback lines\n")
    for who, run in (("control", control), ("candidate", candidate)):
        for j in run.jobs:
            for c in dict.fromkeys(j.cache):
                w(f"  {who:9} {j.job['name']:44} {c[:160]}\n")
    w("\nNotes\n")
    for n in rep.notes:
        w(f"  {n}\n")
    w("\nChecks\n")
    for c in rep.checks:
        w(f"  {c['status']:4} {c['name']}" + (f": {c['detail']}" if c["detail"] and c["status"] != "PASS" else
                                              f" ({c['detail']})" if c["detail"] else "") + "\n")
    fails = sum(c["status"] == "FAIL" for c in rep.checks)
    w(f"\n{'EQUIVALENT' if not fails else f'NOT EQUIVALENT: {fails} failed check(s)'}; "
      f"{sum(c['status'] == 'WARN' for c in rep.checks)} warning(s)\n")
    return fails


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("control", type=int)
    ap.add_argument("candidate", type=int)
    ap.add_argument("--repo", default=os.environ.get("GH_REPO", "MrGreenGaming14/omp-gui"))
    ap.add_argument("--control-attempt", type=int)
    ap.add_argument("--candidate-attempt", type=int)
    ap.add_argument("--cache-dir", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "warm-compare"))
    ap.add_argument("--refresh", action="store_true", help="re-download cached API data and logs")
    ap.add_argument("--seed-sha", help="commit the warm seed compiled; checks every changed crate was recompiled")
    ap.add_argument("--allow-rerun", action="store_true", help="accept run_attempt > 1 (warning instead of failure)")
    ap.add_argument("--allow-sha-mismatch", action="store_true", help="development only: different commits warn instead of fail")
    ap.add_argument("--verify-archives", action="store_true", help="download release archives, check sha256 and members")
    ap.add_argument("--queue-warn", type=float, default=60, help="warn when any job queued longer (seconds)")
    ap.add_argument("--json", help="write the full report here")
    args = ap.parse_args()
    f = Fetcher(args.repo, args.cache_dir, args.refresh)
    control = f.run(args.control, args.control_attempt)
    candidate = f.run(args.candidate, args.candidate_attempt)
    rep, tc, td = compare(control, candidate, args)
    fails = print_report(rep, control, candidate, tc, td, sys.stdout)
    if args.json:
        with open(args.json, "w") as out:
            json.dump({"control": {"run": control.run["id"], "attempt": control.run["run_attempt"], "timing": tc},
                       "candidate": {"run": candidate.run["id"], "attempt": candidate.run["run_attempt"], "timing": td},
                       "checks": rep.checks, "notes": rep.notes,
                       "jobs": {who: [{"name": j.job["name"], "os": j.os, "image": j.image, "shas": j.shas,
                                        "cache": list(dict.fromkeys(j.cache)), "compiled_workspace": sorted(j.compiled),
                                        "nextest": [{"lane": i["lane"], "start": i["start"], "summary": i["summary"],
                                                     "passed": sum(s == "PASS" for s, _, _ in i["statuses"])} for i in j.nextest]}
                                       for j in run.jobs] for who, run in (("control", control), ("candidate", candidate))}},
                      out, indent=1, default=str)
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
