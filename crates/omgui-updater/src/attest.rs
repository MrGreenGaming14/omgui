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
mod tests {
    use super::*;

    const UV_BUNDLE: &[u8] = include_bytes!("../tests/fixtures/uv-provenance.sigstore.json");
    const UV_TARBALL: &str = "0bc2e0afabc7791518b20545e54bc5dec8c401b4063ce4b5060133a73210f8ee";

    fn uv_release() -> Attester { Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/main") }

    #[test]
    fn accepts_a_real_github_provenance_attestation() {
        verify(UV_BUNDLE, UV_TARBALL, &[Attester::github_workflow("o/r", "nightly.yml", "refs/heads/main"), uv_release()]).unwrap();
    }

    #[test]
    fn rejects_another_workflow_ref_or_artifact() {
        assert!(verify(UV_BUNDLE, UV_TARBALL, &[Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/evil")]).is_err());
        assert!(verify(UV_BUNDLE, UV_TARBALL, &[Attester { issuer: "https://accounts.google.com".into(), ..uv_release() }]).is_err());
        assert!(verify(UV_BUNDLE, &"0".repeat(64), &[uv_release()]).is_err(), "an artifact the statement doesn't name");
        assert!(verify(UV_BUNDLE, UV_TARBALL, &[]).is_err());
    }

    #[test]
    fn rejects_a_tampered_bundle() {
        let mut bundle: serde_json::Value = serde_json::from_slice(UV_BUNDLE).unwrap();
        let payload = bundle["dsseEnvelope"]["payload"].as_str().unwrap().replacen('e', "f", 1);
        bundle["dsseEnvelope"]["payload"] = payload.into();
        assert!(verify(&serde_json::to_vec(&bundle).unwrap(), UV_TARBALL, &[uv_release()]).is_err());
    }
}
