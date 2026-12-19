use omgui_util_api::error::{Errc, Result};
use serde::{Deserialize, Serialize};
use sigstore_trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot};
use sigstore_types::{Bundle, Sha256Hash};
use sigstore_verify::VerificationPolicy;

pub const GITHUB_ACTIONS: &str = "https://token.actions.githubusercontent.com";
pub const OMGUI_REPOSITORY_ID: &str = "1463545861";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attester {
    pub identity: String,
    pub issuer: String,
    pub repository_id: Option<String>,
}

impl Attester {
    pub fn github_workflow(repo: &str, workflow: &str, git_ref: &str) -> Self {
        Self { identity: format!("https://github.com/{repo}/.github/workflows/{workflow}@{git_ref}"), issuer: GITHUB_ACTIONS.to_owned(), repository_id: None }
    }

    pub fn github_repository(repository_id: &str, workflow: &str, git_ref: &str) -> Self {
        Self {
            identity: format!("/.github/workflows/{workflow}@{git_ref}"),
            issuer: GITHUB_ACTIONS.to_owned(),
            repository_id: Some(repository_id.to_owned()),
        }
    }

    fn check(&self, digest: Sha256Hash, bundle: &Bundle, root: &TrustedRoot) -> std::result::Result<(), String> {
        let Some(id) = &self.repository_id else {
            let policy = VerificationPolicy::new(self.identity.as_str(), self.issuer.as_str());
            return sigstore_verify::verify(digest, bundle, &policy, root).map(drop).map_err(|e| e.to_string());
        };
        let policy = VerificationPolicy::any_identity().require_issuer(self.issuer.as_str());
        let result = sigstore_verify::verify(digest, bundle, &policy, root).map_err(|e| e.to_string())?;
        let claims = &result.certificate().ok_or("the bundle has no signing certificate")?.ci_claims;
        if claims.source_repository_identifier.as_deref() != Some(id.as_str()) {
            return Err(format!("signed by another repository ({})", claims.source_repository_identifier.as_deref().unwrap_or("none")));
        }
        let git_ref = self.identity.rsplit_once('@').map(|(_, git_ref)| git_ref);
        if claims.source_repository_ref.as_deref() != git_ref {
            return Err(format!("built from {} instead of {}", claims.source_repository_ref.as_deref().unwrap_or("no ref"), git_ref.unwrap_or("")));
        }
        if !matches!(claims.build_trigger.as_deref(), Some("push" | "workflow_dispatch")) {
            return Err(format!("started by {} instead of a push or manual run", claims.build_trigger.as_deref().unwrap_or("an unknown event")));
        }
        let source = claims.source_repository_uri.as_deref().ok_or("the certificate names no source repository")?;
        let repo = source.strip_prefix("https://github.com/")
            .filter(|repo| matches!(repo.split('/').collect::<Vec<_>>()[..], [owner, name] if !owner.is_empty() && !name.is_empty()))
            .ok_or_else(|| format!("unexpected source repository {source}"))?;
        let expected = format!("https://github.com/{repo}{}", self.identity);
        match result.identity() {
            Some(identity) if identity.as_str() == expected => Ok(()),
            identity => Err(format!("signed by {} instead of {expected}", identity.map_or("no identity", |i| i.as_str()))),
        }
    }
}

pub fn verify(bundle_json: &[u8], sha256_hex: &str, attesters: &[Attester]) -> Result<()> {
    let rejected = |why: String| omgui_util_api::error::err(Errc::PermissionDenied, format!("build attestation rejected: {why}"));
    let bundle: Bundle = serde_json::from_slice(bundle_json).map_err(|e| rejected(e.to_string()))?;
    let digest = Sha256Hash::from_hex(sha256_hex).map_err(|e| rejected(e.to_string()))?;
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).map_err(|e| rejected(e.to_string()))?;
    let mut failures = Vec::new();
    for attester in attesters {
        match attester.check(digest, &bundle, &root) {
            Ok(()) => return Ok(()),
            Err(e) => failures.push(format!("{}{}: {e}", attester.repository_id.as_deref().map_or(String::new(), |id| format!("repository {id} ")), attester.identity)),
        }
    }
    Err(rejected(if failures.is_empty() { "no attester is trusted for this product".to_owned() } else { failures.join("; ") }))
}

#[cfg(test)]
mod tests;
