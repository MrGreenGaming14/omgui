use std::sync::Arc;

use omgui_util_api::error::{Errc, Result};

pub fn client_config() -> Result<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| omgui_util_api::error::err(Errc::Internal, format!("building the HTTP client: {e}")))?;
    Ok(config.with_root_certificates(roots).with_no_client_auth())
}
