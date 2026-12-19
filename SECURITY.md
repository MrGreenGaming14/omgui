# Security Policy

## Reporting a vulnerability

Do not open a public issue, pull request or discussion for a suspected vulnerability. Keep sensitive findings, reproductions, credentials and raw logs out of public issues and out of this repository.

GitHub private vulnerability reporting is currently disabled for this repository. No security email address or separate public intake route is published; do not guess or use an unlisted contact. Until private vulnerability reporting is enabled, share reports only through a private maintainer channel and notify the security owner, @MrGreenGaming14. Enabling GitHub private vulnerability reporting and updating this section is owned by @MrGreenGaming14.

## Triage and severity

@MrGreenGaming14 owns security triage. Triage confirms the affected component and supported Windows/Linux x64 release, distinguishes build-time or test-only findings from reachable runtime behavior, reproduces the issue when possible, checks the CISA KEV catalog, Go vulnerability database, RustSec and relevant vendor advisories, and assigns a severity and fix owner. Sensitive details stay in private tracking and are linked publicly only in redacted form.

Severity is based on reachable impact, not on a scanner label alone:

- Critical: reachable code execution, signing or update integrity compromise, or widespread loss of user data or credentials. Mitigate immediately; block release until fixed or a documented mitigation is verified.
- High: reachable privilege escalation, sandbox or shared-folder confinement escape, remote authorization bypass, or sensitive data disclosure. Fix or record an explicit disposition before release.
- Medium: limited impact or meaningful preconditions. Schedule a fix with an owner and deadline.
- Low: defense-in-depth or minor impact. Track in normal maintenance.

An applicable known-exploited vulnerability or a reachable high or critical finding blocks security sign-off. A waiver is not a pass.

## Ownership

@MrGreenGaming14 owns security-sensitive paths, including release workflows, packaging, the updater, trust and signing policy, sandboxing, peer networking, remote and SSH handling, and the native desktop addon. `.github/CODEOWNERS` records these review owners. Changes to `SECURITY.md`, `.github/CODEOWNERS` and those sensitive paths require review from @MrGreenGaming14.

## Guardrails and exceptions

- Keep vulnerability details, credentials, tokens and raw logs out of public issues, pull requests, commit messages and CI output.
- Release and CI workflows use least-privilege permissions and pinned external Actions. Sensitive changes require the recorded owner's review.
- Branch and tag protections, Actions policy, secret protection and release permissions are repository settings, not source files. @MrGreenGaming14 owns them; verify their current state in repository settings before each release candidate and record redacted evidence in #1264. Unavailable controls must be recorded with a compensating measure and an owner.
- Any exception or deferral is time-bounded and must record the owner, scope, rationale, compensating measure, expiry date and follow-up issue. Open-ended exceptions are not permitted; an expired exception must be re-reviewed or closed.
