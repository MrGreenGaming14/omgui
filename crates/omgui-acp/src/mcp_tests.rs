use super::*;
use omgui_contracts_account::McpServerSpec;

#[test]
fn loa_transport_negotiates_http_or_stdio() {
    let config = SessionConfig {
        mcp_servers: vec![McpServerSpec {
            name: "loa".into(),
            transport: McpTransport::Http {
                url: "http://127.0.0.1:32123/loa".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer fixture".into())]),
            },
        }],
        ..Default::default()
    };
    let http = mcp_servers(&config, &json!({"mcpCapabilities":{"http":true}}), true).unwrap();
    assert_eq!(http[0]["type"], "http");
    assert_eq!(http[0]["headers"][0]["value"], "Bearer fixture");
    let stdio = mcp_servers(&config, &json!({}), true).unwrap();
    assert_eq!(stdio[0]["args"], json!(["mcp-bridge"]));
    assert_eq!(stdio[0]["env"][1], json!({"name":"OMGUI_LOA_AUTH","value":"Bearer fixture"}));
}
