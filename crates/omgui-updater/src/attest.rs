//! Keyless build attestations: a Sigstore bundle proving a GitHub workflow built the artifact.

use omgui_util::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use sigstore_trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot};
use sigstore_types::{Bundle, Sha256Hash};
use sigstore_verify::VerificationPolicy;

/// OIDC issuer of GitHub Actions' workload identity tokens.
pub const GITHUB_ACTIONS: &str = "https://token.actions.githubusercontent.com";

/// Who must have attested an artifact: the signing certificate's identity (for GitHub Actions,
/// `https://github.com/<owner>/<repo>/<workflow path>@<ref>`) and its OIDC issuer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attester {
    pub identity: String,
    pub issuer: String,
}

impl Attester {
    /// A workflow in a GitHub repository, run from `git_ref` (e.g. `refs/heads/main`).
    pub fn github_workflow(repo: &str, workflow: &str, git_ref: &str) -> Self {
        Self { identity: format!("https://github.com/{repo}/.github/workflows/{workflow}@{git_ref}"), issuer: GITHUB_ACTIONS.to_owned() }
    }
}

/// Checks that `bundle_json` is a Sigstore bundle, logged in the public-good transparency log,
/// whose certificate one of `attesters` holds, and that it covers the artifact with SHA-256 `sha256_hex`.
pub fn verify(bundle_json: &[u8], sha256_hex: &str, attesters: &[Attester]) -> Result<()> {
    let rejected = |why: String| Error::new(Errc::PermissionDenied, format!("build attestation rejected: {why}"));
    let bundle: Bundle = serde_json::from_slice(bundle_json).map_err(|e| rejected(e.to_string()))?;
    let digest = Sha256Hash::from_hex(sha256_hex).map_err(|e| rejected(e.to_string()))?;
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).map_err(|e| rejected(e.to_string()))?;
    let mut failures = Vec::new();
    for attester in attesters {
        let policy = VerificationPolicy::new(attester.identity.as_str(), attester.issuer.as_str());
        match sigstore_verify::verify(digest, &bundle, &policy, &root) {
            Ok(_) => return Ok(()),
            Err(e) => failures.push(format!("{}: {e}", attester.identity)),
        }
    }
    Err(rejected(if failures.is_empty() { "no attester is trusted for this product".to_owned() } else { failures.join("; ") }))
}

#[cfg(test)]
mod tests;
