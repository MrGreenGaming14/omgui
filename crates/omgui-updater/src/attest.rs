use omgui_util_api::error::{Errc, Result};
use serde::{Deserialize, Serialize};
use sigstore_trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot};
use sigstore_types::{Bundle, Sha256Hash};
use sigstore_verify::VerificationPolicy;

pub const GITHUB_ACTIONS: &str = "https://token.actions.githubusercontent.com";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attester {
    pub identity: String,
    pub issuer: String,
}

impl Attester {
    pub fn github_workflow(repo: &str, workflow: &str, git_ref: &str) -> Self {
        Self { identity: format!("https://github.com/{repo}/.github/workflows/{workflow}@{git_ref}"), issuer: GITHUB_ACTIONS.to_owned() }
    }
}

pub fn verify(bundle_json: &[u8], sha256_hex: &str, attesters: &[Attester]) -> Result<()> {
    let rejected = |why: String| omgui_util::error::err(Errc::PermissionDenied, format!("build attestation rejected: {why}"));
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
