use super::*;

#[tokio::test]
async fn local_http_requires_a_live_token_and_rejects_browser_origins() {
    let host = HttpHost::start(vec![("loa".into(), ToolServer::new(Vec::new(), "loa"))]).await.unwrap();
    let client = reqwest::Client::builder().tls_backend_preconfigured(omgui_util::tls::client_config().unwrap()).no_proxy().build().unwrap();
    let url = host.url("loa");
    let unauthorized = client.post(&url).send().await.unwrap();
    assert_eq!(unauthorized.status(), http::StatusCode::UNAUTHORIZED);
    let token = host.token(CallCtx { session_id: "parent".into(), ..Default::default() });
    let from_browser = client.post(&url).bearer_auth(&token).header("Origin", "null").send().await.unwrap();
    assert_eq!(from_browser.status(), http::StatusCode::FORBIDDEN);
    host.forget("parent");
    let revoked = client.post(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(revoked.status(), http::StatusCode::UNAUTHORIZED);
}
