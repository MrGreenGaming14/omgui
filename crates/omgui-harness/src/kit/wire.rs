use super::*;
use serde_json::json;

type CallGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

struct WireCall {
    gate: Mutex<Option<CallGate>>,
    _settled: oneshot::Sender<()>,
}

#[async_trait]
impl Inbound for WireCall {
    async fn on_request(&self, method: &str, params: Json) -> Result<Json> {
        let gate = self.gate.locked().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        if method == "host_tool_call" {
            Ok(json!({"type":"host_tool_result","id":params["id"],"result":params["label"]}))
        } else {
            Ok(params)
        }
    }

    async fn on_notification(&self, _: &str, _: Json) {}
    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
}

pub struct Wire<F> {
    core: Arc<Core<F>>,
    pub peer: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl<F: Framing> Wire<F> {
    pub fn new(framing: F) -> Self {
        let (out, peer) = mpsc::unbounded_channel();
        let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });
        Self { core, peer }
    }

    pub async fn dispatch(&self, line: &[u8]) -> oneshot::Receiver<()> {
        self.dispatch_with_gate(line, None).await
    }

    async fn dispatch_with_gate(&self, line: &[u8], gate: Option<CallGate>) -> oneshot::Receiver<()> {
        let (_settled, done) = oneshot::channel();
        let inbound: Arc<dyn Inbound> = Arc::new(WireCall { gate: Mutex::new(gate), _settled });
        self.core.dispatch(line, &inbound).await;
        done
    }

    pub async fn hold(&self, line: &[u8]) -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
        let (entered, ready) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let done = self.dispatch_with_gate(line, Some((entered, held))).await;
        ready.await.expect("the wire request must reach its handler");
        (release, done)
    }
}
