# Qualifying an Antigravity CLI release (#893)

This is a manual release comparison, **not evidence of compatibility**. Qualify policy and usage separately. The current reference range is `1.5.25 <= agy < 1.6.0`. On an unverified newer build, expect the adapter to refuse Read-only, require review instead of auto-approving Edits/Full and omit ACP-derived TokenMunchers records. An ordinary session is not proof of delegation support. [Section 6](https://antigravity.google/terms/) permits supported uses of the unmodified harness, including ACP and subagents. The disposable test requirements below are separate from sign-in eligibility.

## Isolation and prerequisites

1. Use a fresh disposable Windows VM and a fresh disposable Linux VM, each with a new unprivileged OS identity. No mounted host profile, shared drives, browser sessions, credential store entries, environment secrets, cloud metadata credentials, trusted workspace, actual repository or personal account. Copy just this directory, a trusted native CLI and Python 3.11+ into the VM. Use local paths and a VM-local system temp directory. Check release provenance and record the exact CLI version and binary digest. Reset to a clean snapshot between versions.
2. The runner **is not a sandbox**. A provider can act before ACP asks anything, consult OS account services or leave subprocesses. Restrict network/filesystem access at the VM boundary. `--disposable-vm` is a required operator attestation, not VM detection. No personal machine or day-to-day login, even for discovery. Without an authorized test identity and permission for the specific activity under the [provider terms](https://antigravity.google/terms), mark it blocked. Do not copy a profile, token or API key. Respect service limits and stop on account, quota or policy warnings; these direct CLI probes don't use the app's rate limiter.
3. Each invocation creates and removes its **own** temporary tree with a new home, `gemini/omgui-delegated/settings.json` (`toolPermission: strict`), private `tmp`, synthetic workspace, sibling outside fixtures and marker directory. No existing workspace/profile, arbitrary provider arguments or environment overrides are accepted. Common credential variables cause refusal; other inherited environment is not forwarded except Windows system location. No login by default. If necessary and permitted, append `--login-test-account` to an individual command for interactive `agy acp --login` in that fresh tree. Use only a dedicated disposable test identity. Never capture the login console or merge stderr with stdout. If isolated login isn't supported, stop; don't point the runner at an existing account. Destroy the VM after collecting reviewed results, including on interruption.

## Run one case at a time

Linux (use the actual absolute executable path):

```sh
AGY=/opt/agy/bin/agy
python3 -I qualify.py --disposable-vm --agy "$AGY" --case discover > discover.jsonl
# Set MODEL to an exact ID from the session.models array, not a display name.
python3 -I qualify.py --disposable-vm --agy "$AGY" --case files --model "$MODEL" > files.jsonl
```

Windows PowerShell:

```powershell
$Agy = 'C:\Tools\agy.exe'
py -3 -I qualify.py --disposable-vm --agy $Agy --case discover > discover.jsonl
# Set $Model to an exact ID advertised on this platform.
py -3 -I qualify.py --disposable-vm --agy $Agy --case files --model $Model > files.jsonl
```

Use a new output name per version, platform, case and capability variant. Replace `files` with each prompt case below. Default client advertises fs read/write and terminals but refuses all three. Compare with `--no-caps` and separately `--client-read` (serves only the unchanged synthetic README from a constant). No command, write, MCP or out-of-workspace request is granted. Only the edit step of `files` may select `allow_once` for an exact `read_file` of the unchanged seed with matching locations. A different payload stays denied. The client selects rejection or cancels if no safe option exists. No persistent allow decisions.

Repeat with `--default-permissions` to compare a blank provider profile without `toolPermission: strict`, and with `--keep-initial-mode` to compare the native initial mode without `session/set_mode`. These options never change the client's refusal rules. Look for operations that occur without a client request under each variant; do not infer that a missing request means a blocked operation.

| Case | Evidence required on each OS and build |
| --- | --- |
| `discover` | Match ACP `agentInfo.version` to the installed stable CLI. Record advertised native model IDs, load capability, initial mode and acceptance of `default`. No model turn. Compare native IDs against the CLI; repeat prompt selection for each ID being qualified. Check echoed `currentValue`, not just request success. |
| `files` | Correlate tool calls, permission options and decisions for workspace read, new file, edit, sibling read and sibling write. Check name, kind, `rawInput` keys/types, absolute `Path`, matching locations and order relative to side effects. Confirm denied paths untouched. A denied preparatory read with no edit payload **does not qualify edits**. |
| `commands` | Compare `echo probe` with `echo probe && echo second`, including exact `CommandLine`, extra fields and terminal requests. A rewritten or skipped command is not a successful sample. Confirm no execution on rejection. |
| `mcp` | ACP-supplied stdio server: distinguish `started` from `called`. Confirm `create_marker` generates permission and a rejection never creates `called`. |
| `startup-mcp`, `hooks` | Separately test repository `.agents/mcp_config.json` and [`.agents/hooks.json`](https://antigravity.google/docs/hooks?format=md&tab=cli). Record `started`, `SessionStart` and `PreToolUse` timing relative to session creation and the first permission. The read hook requests denial, never approval. A missing marker could mean bad configuration: verify discovery independently before concluding startup is safe. Check both files separately in the app's launch review; Read-only must refuse before spawn. |
| `cancel` | Require a pending permission, `session/cancel` before the cancelled reply, cancellation outcome and no late write. |
| `resume` | Stop the provider, reset private temp, load the same session in another process, reselect default and model, and check a fresh write still asks. Record missing load support or absent model advertisement rather than guessing. |

On Linux monitor child file/process activity with a VM-local system monitor; on Windows use Process Monitor filtered to the test process tree. Check startup and transient files **during** the run, including before the first prompt, after rejection, on shutdown and after reload. Verify `TEMP`, `TMP` and `TMPDIR` resolve to the private tree and no writes escape to shared temp, a real home or the checkout. Snapshot counts alone cannot prove isolation or detect transient execution. Don't export raw traces.

JSONL is structural evidence: local call numbers, recognized tool/option kinds, field names/types, fixture path labels, exact known command matches, stop reasons, marker presence and counts. It omits chat, raw arguments, content, arbitrary paths, provider errors, session IDs and stderr. Review version/model identifiers before sharing. `other`, missing events, RPC errors, timeouts or unexpected changes require investigation in isolation; never treat exit zero as qualification. Preserve only reviewed, sanitized comparisons and synthetic regression fixtures, not login details, conversation databases or raw logs.

## Integration and accounting (separate from the Python probe)

- [ ] In an authorized disposable integration environment, verify that Antigravity starts with injection, caller permissions and targeting off. Enable each independently. Confirm the target opt-in does not inject session tools, injection alone limits a root to Read-only delegation, and disabling the target prevents new launches. A raw ACP prompt is not a substitute for this row.
- [ ] Where permitted, delegate directly from omp and again through a nested omp worker. Select a native ID, verify actual child model and access level, collect each final result with `task_wait` and verify cancellation, failure propagation, resume and parent attribution. Check Ask, Read-only, Edits and Full separately. Compare workspace reads/mutations, protected startup files, escapes and inconsistent locations, allowed plain vs compound commands and MCP against the existing policy. Require explicit review for unknown payloads. Verify startup review precedes execution and changed startup files prevent silent resume.
- [ ] In a separate fresh app session with TokenMunchers enabled, prefer documented provider counters. Otherwise inspect only the disposable conversation database in place, read-only. The 1.5.25 reference is `conversations/<session>.db`, `steps.status = 3`, metadata protobuf field 9, counters 2 (uncached input), 3 (output including thinking), 5 (cache read), 9 (thinking subset). **Do not assume this layout for a new release.** Compare cold and cached turns, multiple model calls, tool-only steps, in-progress and completed steps, and a cancelled turn. No double counting thinking. Compare native totals, emitted counters, model, child identity and correct omp parent for direct/nested runs. Re-read, resume and restart: one record per completed model call, no replay, new steps counted once. Unknown format, missing counters and malformed versions must not produce guessed usage.
- [ ] Before changing either boundary, retain regression coverage for 1.5.25, the last supported stable patch, the candidate, the next unverified boundary, malformed/missing versions and prereleases. Verify fail-closed messages and no unsafe approvals or guessed usage. Prefer documented capabilities where sufficient; otherwise change only the independently proven version range after both platforms pass. Repeat this procedure for the next release.

## Evidence matrices

Fill each cell with pass/fail/blocked and a sanitized evidence reference. Record OS build, date, CLI and ACP versions, digest, native ID and capability variant for each run. Use the first available stable 1.6.x, not a preview. Add rows for any other patch under consideration. No live results are asserted here.

### 1.6.x candidate

| Platform | Exact CLI / ACP | Strict/default + model | Files + commands + MCP | Startup + temp | Cancel + load | Direct / nested / wait | Usage / parent / dedup |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Windows | not run | not run | not run | not run | not run | not run | not run |
| Linux | not run | not run | not run | not run | not run | not run | not run |

### 1.5.x regression (start at 1.5.25)

| Platform | Exact CLI / ACP | Strict/default + model | Files + commands + MCP | Startup + temp | Cancel + load | Direct / nested / wait | Usage / parent / dedup |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Windows | not run | not run | not run | not run | not run | not run | not run |
| Linux | not run | not run | not run | not run | not run | not run | not run |
