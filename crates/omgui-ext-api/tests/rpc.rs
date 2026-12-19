use omgui_ext_api::*;
use serde_json::{Value, json};

struct Echo;
impl ExtensionHandle for Echo {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult {
        match call {
            ExtensionCall::Activate {} => host.call(HostCall::Get { key: "color".into() }),
            _ => panic!("unexpected extension method"),
        }
    }
}

struct Colors;
impl Host for Colors {
    fn call(&mut self, call: HostCall) -> RpcResult {
        match call {
            HostCall::Get { key } if key == "color" => Ok(json!("red")),
            _ => panic!("unexpected host call"),
        }
    }
}

#[test]
fn nested_calls_use_distinct_request_and_reply_streams() {
    let mut transport = InProcess::new(Box::new(Echo)).unwrap();
    let reply = transport.request(json!({"jsonrpc":"2.0","id":42,"method":"activate","params":{}}), &mut Colors).unwrap();
    assert_eq!(reply, json!({"jsonrpc":"2.0","id":42,"result":"red"}));
    let error = Response::new(7, Err("denied".into()));
    assert_eq!(serde_json::to_value(error).unwrap(), json!({"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"denied"}}));
    assert!(Response::new(7, Ok(Value::Null)).result(8).is_err());
}

#[test]
fn rejects_wrong_framing_unknown_methods_and_protocol_versions() {
    for (version, method) in [("1.0", "sessions.list"), ("2.0", "shell") ] {
        let frame = json!({"jsonrpc":version,"id":4,"method":method,"params":{}});
        assert!(serde_json::from_value::<Request<HostCall>>(frame).is_err());
    }
    let mut transport = InProcess::new(Box::new(Echo)).unwrap();
    let response = transport.request(json!({"jsonrpc":"2.0","id":9,"method":"initialize","params":{
        "protocol":2, "settings":{}, "grants":[], "manifest":{
            "manifest":1,"id":"echo","version":"1","title":"Echo","trust":"bundled","permissions":[],
            "enabledByDefault":true,"contributes":{},"entry":{"runtime":"native","main":"echo"}
        }
    }}), &mut Colors).unwrap();
    assert_eq!(response["error"]["message"], "unsupported Host RPC protocol");
}

#[test]
fn subscription_and_decision_events_match_the_wire_vocabulary() {
    let call = ExtensionCall::Session(SessionEvent { session: "a".into(), kind: EventKind::DecisionWaiting { decision: 6 } });
    assert_eq!(serde_json::to_value(call).unwrap(), json!({"method":"session/event","params":{"session":"a","kind":"decisionWaiting","decision":6}}));
    let frame = json!({"jsonrpc":"2.0","id":4,"method":"sessions.subscribe","params":{}});
    let request: Request<HostCall> = serde_json::from_value(frame).unwrap();
    assert_eq!(request.call.capability(), Capability::SessionsRead);
}
