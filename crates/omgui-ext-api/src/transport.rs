use std::sync::mpsc::{self, Receiver, Sender};
use serde_json::Value;
use crate::{ExtensionCall, HostCall, JsonRpc, PROTOCOL, Request, Response, RpcResult};

pub trait Host {
    fn call(&mut self, call: HostCall) -> RpcResult;
}

pub trait ExtensionHandle: Send + 'static {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult;
}

/// One ordered request stream per instance. Nested extension-to-host calls
/// are serviced before the outer response, without sharing application state.
pub trait Transport: Send {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult;
}

pub struct InProcess {
    send: Sender<Value>,
    receive: Receiver<Value>,
}

impl InProcess {
    pub fn new(mut extension: Box<dyn ExtensionHandle>) -> std::io::Result<Self> {
        let (send, requests) = mpsc::channel();
        let (responses, receive) = mpsc::channel();
        std::thread::Builder::new().name("extension".into()).spawn(move || {
            let mut peer = Self { send: responses, receive: requests };
            while let Ok(frame) = peer.receive.recv() {
                let Ok(request) = serde_json::from_value::<Request<ExtensionCall>>(frame) else { break };
                let result = match request.call {
                    ExtensionCall::Initialize { protocol, .. } if protocol != PROTOCOL => Err("unsupported Host RPC protocol".into()),
                    call => extension.dispatch(call, &mut peer),
                };
                if peer.reply(request.id, result).is_err() { break; }
            }
        })?;
        Ok(Self { send, receive })
    }

    fn reply(&self, id: u64, result: RpcResult) -> Result<(), String> {
        let response = serde_json::to_value(Response::new(id, result)).map_err(|e| e.to_string())?;
        self.send.send(response).map_err(|e| e.to_string())
    }
}

impl Host for InProcess {
    fn call(&mut self, call: HostCall) -> RpcResult {
        // A synchronous nested request cannot overlap another nested request.
        let frame = serde_json::to_value(Request { jsonrpc: JsonRpc::V2, id: 1, call }).map_err(|e| e.to_string())?;
        self.send.send(frame).map_err(|e| e.to_string())?;
        let frame = self.receive.recv().map_err(|e| e.to_string())?;
        serde_json::from_value::<Response>(frame).map_err(|e| e.to_string())?.result(1)
    }
}

impl Transport for InProcess {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult {
        self.send.send(frame).map_err(|e| e.to_string())?;
        loop {
            let frame = self.receive.recv().map_err(|e| e.to_string())?;
            if frame.get("method").is_none() { return Ok(frame); }
            let request: Request<HostCall> = serde_json::from_value(frame).map_err(|e| e.to_string())?;
            self.reply(request.id, host.call(request.call))?;
        }
    }
}
