use super::*;

const UV_BUNDLE: &[u8] = include_bytes!("../../tests/fixtures/uv-provenance.sigstore.json");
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
