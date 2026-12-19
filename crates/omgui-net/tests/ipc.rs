use data_encoding::{BASE64, HEXLOWER};
use omgui_bus_api::trust::TlsVerifySigner;
use omgui_net::{NetdClient, pipe};
use omgui_trust::NodeIdentity;
use omgui_util_api::error::Errc;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const EXE_NAME: &str = if cfg!(windows) { "omgui-netd.exe" } else { "omgui-netd" };

fn build_daemon() -> &'static Path {
    static EXE: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        if let Some(exe) = std::env::var_os("OMGUI_NETD") { return PathBuf::from(exe); }
        let out_dir = std::env::temp_dir().join(format!("omgui-netd-test-{}", std::process::id()));
        std::fs::create_dir_all(&out_dir).expect("create daemon build dir");
        let out = out_dir.join(EXE_NAME);
        let built = std::process::Command::new("go")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../netd"))
            .args(["build", "-tags", "omgui_netd_test", "-o"]).arg(&out).arg("./cmd/omgui-netd")
            .output().unwrap_or_else(|e| panic!("failed to run go build: {e}"));
        assert!(built.status.success(), "go build failed:\n{}", String::from_utf8_lossy(&built.stderr));
        out
    });
    EXE.as_path()
}

fn test_signer() -> Arc<dyn TlsVerifySigner> { Arc::new(NodeIdentity::generate().expect("generate identity")) }

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let res = unsafe { libc::kill(pid as libc::pid_t, 0) };
        res == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() { return false; }
        let mut code = 0u32;
        let alive = unsafe { GetExitCodeProcess(handle, &mut code) } != 0 && code == STILL_ACTIVE as u32;
        unsafe { CloseHandle(handle) };
        alive
    }
}

fn wait_until(mut cond: impl FnMut() -> bool, msg: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !cond() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cond(), "{msg} after {timeout:?}");
}

fn wait_gone(pid: u32, timeout: Duration) {
    wait_until(|| !process_alive(pid), &format!("daemon {pid} still alive"), timeout);
}

#[cfg(unix)]
fn wait_dir_gone(dir: &Path, timeout: Duration) {
    wait_until(|| !dir.exists(), &format!("endpoint directory still present: {}", dir.display()), timeout);
}

#[cfg(unix)]
#[tokio::test]
async fn connects_when_the_socket_exists_before_the_daemon_listens() {
    use tokio::net::UnixSocket;

    let endpoint = pipe::new_endpoint();
    let dir = Path::new(&endpoint).parent().unwrap();
    std::fs::create_dir(dir).unwrap();
    let socket = UnixSocket::new_stream().unwrap();
    socket.bind(&endpoint).unwrap();
    let mut socket = Some(socket);
    let mut listener = None;
    let mut client = pipe::connect_retry(&endpoint, Duration::from_secs(5), || {
        listener = Some(socket.take().unwrap().listen(1).unwrap());
        None
    }).await.unwrap();
    std::fs::remove_file(&endpoint).unwrap();
    std::fs::remove_dir(dir).unwrap();
    let (mut server, _) = listener.unwrap().accept().await.unwrap();
    server.write_u8(1).await.unwrap();
    assert_eq!(client.read_u8().await.unwrap(), 1);
}

async fn expect_bad_auth(endpoint: &str, tag: u8, key: &[u8]) {
    let mut conn = pipe::connect_retry(endpoint, Duration::from_secs(5), || None).await.expect("connect");
    let mut auth = Vec::with_capacity(1 + key.len());
    auth.push(tag);
    auth.extend_from_slice(key);
    conn.write_all(&auth).await.expect("write auth");
    let mut byte = [0u8; 1];
    match conn.read(&mut byte).await {
        Ok(0) => {}
        Ok(n) => panic!("expected rejection (no ack), got {n} bytes"),
        Err(_) => {}
    }
}

async fn echo_token(client: &NetdClient) -> [u8; 16] {
    let resp: serde_json::Value = client.call("test.echo_stream", &serde_json::json!({})).await.expect("test.echo_stream");
    HEXLOWER.decode(resp["stream_token"].as_str().expect("stream_token string").as_bytes()).expect("decodable token").try_into().expect("16-byte token")
}

#[tokio::test]
async fn protocol_acceptance() {
    let signer = test_signer();
    let client = NetdClient::spawn(build_daemon(), signer.clone()).await.expect("spawn client");

    let mut transcript = vec![0x20u8; 64];
    transcript.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
    transcript.extend(std::iter::repeat_n(0xabu8, 48));
    let resp: serde_json::Value = client.call("test.sign", &serde_json::json!({"payload_b64": BASE64.encode(&transcript)}))
        .await.unwrap_or_else(|e| panic!("test.sign failed: {e:?}"));
    let sig: [u8; 64] = BASE64.decode(resp["sig_b64"].as_str().expect("sig_b64 string").as_bytes()).expect("decodable signature").try_into().expect("64-byte signature");
    assert!(omgui_trust::PublicKey::from(signer.public_key()).verify(&transcript, &sig), "signature must verify");
    let mut payload = b"omgui-grant-proof/1\0".to_vec();
    payload.extend_from_slice(&[0x42u8; 32]);
    let err = client.call::<_, serde_json::Value>("test.sign", &serde_json::json!({"payload_b64": BASE64.encode(&payload)}))
        .await.expect_err("grant-proof payload must be denied");
    assert_eq!(err.code, Errc::PermissionDenied);

    let endpoint = client.endpoint().to_string();
    expect_bad_auth(&endpoint, 1, &[7u8; 32]).await;
    expect_bad_auth(&endpoint, 2, &[9u8; 16]).await;
    let token = echo_token(&client).await;
    tokio::time::sleep(Duration::from_millis(10_500)).await;
    expect_bad_auth(&endpoint, 2, &token).await;

    let token = echo_token(&client).await;
    let (mut reader, mut writer) = client.open_data_stream(token).await.expect("open data stream");
    const TOTAL: usize = 2 * 1024 * 1024;
    let expected: Vec<u8> = (0..TOTAL).map(|i| (i % 251) as u8).collect();
    let sent = expected.clone();
    let writer_task = tokio::spawn(async move {
        writer.write_all(&sent).await.expect("write all");
        writer.shutdown().await.expect("half-close writer");
    });
    let received = tokio::spawn(async move {
        let mut received = Vec::new();
        reader.read_to_end(&mut received).await.expect("read all");
        received
    }).await.expect("reader task");
    writer_task.await.expect("writer task");
    assert_eq!(received.len(), TOTAL, "daemon must echo every byte back");
    assert_eq!(received, expected, "echoed bytes must be byte-for-byte identical");

    client.shutdown().await;
}

#[tokio::test]
async fn drop_client_exits_daemon() {
    let client = NetdClient::spawn(build_daemon(), test_signer()).await.expect("spawn client");
    let pid = client.pid().expect("daemon pid");
    #[cfg(unix)]
    let endpoint = client.endpoint().to_string();

    drop(client);

    wait_gone(pid, Duration::from_secs(1));
    #[cfg(unix)]
    wait_dir_gone(Path::new(&endpoint).parent().expect("endpoint parent dir"), Duration::from_secs(1));
}

#[test]
fn helper_parent() {
    let Ok(exe) = std::env::var("OMGUI_NETD_HELPER_EXE") else { return };
    tokio::runtime::Runtime::new().expect("runtime").block_on(async {
        let client = NetdClient::spawn(Path::new(&exe), test_signer()).await.expect("spawn client");
        println!("NETD_HELPER {} {}", client.pid().expect("daemon pid"), client.endpoint());
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
}

#[test]
fn killing_parent_kills_daemon() {
    let exe = build_daemon();
    let mut child = std::process::Command::new(std::env::current_exe().expect("current exe"))
        .args(["--exact", "helper_parent", "--nocapture", "--test-threads=1"])
        .env("OMGUI_NETD_HELPER_EXE", exe)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .expect("spawn helper");
    let stdout = child.stdout.take().expect("helper stdout");
    let mut line = String::new();
    {
        use std::io::BufRead;
        let mut reader = std::io::BufReader::new(stdout);
        loop {
            line.clear();
            if reader.read_line(&mut line).expect("read helper line") == 0 { break; }
            if let Some(pos) = line.find("NETD_HELPER") {
                line.drain(..pos + "NETD_HELPER".len());
                break;
            }
        }
    }
    let mut parts = line.split_whitespace();
    let pid: u32 = parts.next().expect("helper pid").parse().expect("numeric pid");
    #[cfg(unix)]
    let endpoint = parts.next().expect("helper endpoint").to_string();

    child.kill().expect("kill helper");
    let _ = child.wait();

    wait_gone(pid, Duration::from_secs(1));
    #[cfg(unix)]
    wait_dir_gone(Path::new(&endpoint).parent().expect("endpoint parent dir"), Duration::from_secs(1));
}

mod ipc_compat_fixture {
    pub const REV1: &str = "rev1";
    pub const REV2: &str = "rev2";
    pub const REV1_RESPONSE_FIELDS: &[&str] = &["revision", "seq", "value"];
    pub const REV2_RESPONSE_FIELDS: &[&str] = &["note", "revision", "seq", "value"];

    #[derive(Debug, serde::Deserialize)]
    pub struct Rev1Response {
        pub revision: String,
        pub seq: u64,
        pub value: String,
    }

    #[derive(Debug, serde::Deserialize)]
    pub struct Rev2Response {
        pub revision: String,
        pub seq: u64,
        pub value: String,
        #[serde(default)]
        pub note: String,
    }

    #[derive(Debug, serde::Serialize)]
    pub struct Rev1Request<'a> {
        pub op: &'a str,
        pub value: &'a str,
    }

    #[derive(Debug, serde::Serialize)]
    pub struct Rev2Request<'a> {
        pub op: &'a str,
        pub value: &'a str,
        pub note: &'a str,
    }
}

fn assert_wire_fields(value: &Value, expected: &[&str], what: &str) {
    let obj = value.as_object().unwrap_or_else(|| panic!("{what}: expected JSON object, got {value}"));
    let mut actual: Vec<&str> = obj.keys().map(String::as_str).collect();
    actual.sort_unstable();
    assert_eq!(actual.as_slice(), expected, "{what} fields changed");
}

async fn call_compat<Req: serde::Serialize + ?Sized>(client: &NetdClient, params: &Req) -> Value {
    client.call::<_, Value>("test.compat", params).await.unwrap_or_else(|e| panic!("test.compat failed: {e:?}"))
}

async fn expect_unsupported_compat(client: &NetdClient, params: Value, expected_msg: &str) {
    let err = client.call::<_, Value>("test.compat", &params).await.expect_err("unsupported operation must fail");
    assert_eq!(err.code, Errc::Unsupported, "unsupported operation code: {err:?}");
    assert!(err.message.contains(expected_msg), "unsupported operation message {err:?} should contain {expected_msg:?}");
}

#[tokio::test]
async fn ipc_compat_contract() {
    use ipc_compat_fixture::*;

    let client = NetdClient::spawn(build_daemon(), test_signer()).await.expect("spawn client");
    let endpoint = client.endpoint().to_string();

    expect_bad_auth(&endpoint, 1, &[7u8; 32]).await;
    expect_bad_auth(&endpoint, 2, &[9u8; 16]).await;

    let resp = call_compat(&client, &json!({"op": "status"})).await;
    assert_wire_fields(&resp, REV2_RESPONSE_FIELDS, "rev2 initial status");
    assert_eq!(resp["revision"], REV2);
    assert_eq!(resp["seq"], 0);
    assert_eq!(resp["value"], "");
    assert_eq!(resp["note"], "");

    let resp = call_compat(&client, &json!({
        "op": "record",
        "value": "alpha",
        "note": "from-rev2-client",
        "future_optional": {"ignored": true},
    })).await;
    assert_wire_fields(&resp, REV2_RESPONSE_FIELDS, "rev2 record response");
    assert_eq!(resp["revision"], REV2);
    assert_eq!(resp["seq"], 1);
    assert_eq!(resp["value"], "alpha");
    assert_eq!(resp["note"], "from-rev2-client");
    let rev1_client_view: Rev1Response = serde_json::from_value(resp).expect("rev1 client must ignore rev2 response field");
    assert_eq!((rev1_client_view.revision.as_str(), rev1_client_view.seq, rev1_client_view.value.as_str()), (REV2, 1, "alpha"));

    let switched = call_compat(&client, &json!({"op": "set_revision", "revision": REV1})).await;
    assert_eq!(switched["revision"], REV1);
    assert_wire_fields(&switched, REV1_RESPONSE_FIELDS, "rev1 revision response");

    let resp = call_compat(&client, &Rev2Request { op: "record", value: "beta", note: "ignored-by-rev1" }).await;
    assert_wire_fields(&resp, REV1_RESPONSE_FIELDS, "rev1 record response to rev2 client");
    assert_eq!(resp["revision"], REV1);
    assert_eq!(resp["seq"], 2);
    assert_eq!(resp["value"], "beta");
    let rev2_client_view: Rev2Response = serde_json::from_value(resp).expect("rev2 client must accept missing rev1 response field");
    assert_eq!((rev2_client_view.revision.as_str(), rev2_client_view.seq, rev2_client_view.value.as_str()), (REV1, 2, "beta"));
    assert_eq!(rev2_client_view.note, "");
    let status = call_compat(&client, &json!({"op": "status", "note": {"future": true}})).await;
    assert_wire_fields(&status, REV1_RESPONSE_FIELDS, "rev1 ignores the field instead of validating its type");

    let switched = call_compat(&client, &json!({"op": "set_revision", "revision": REV2})).await;
    assert_eq!(switched["revision"], REV2);

    let resp = call_compat(&client, &Rev1Request { op: "record", value: "gamma" }).await;
    assert_wire_fields(&resp, REV2_RESPONSE_FIELDS, "rev2 record response to rev1 client");
    assert_eq!(resp["revision"], REV2);
    assert_eq!(resp["seq"], 3);
    assert_eq!(resp["value"], "gamma");
    assert_eq!(resp["note"], "");
    let rev1_client_view: Rev1Response = serde_json::from_value(resp).expect("rev1 client must ignore rev2 response field");
    assert_eq!((rev1_client_view.revision.as_str(), rev1_client_view.seq, rev1_client_view.value.as_str()), (REV2, 3, "gamma"));

    let switched = call_compat(&client, &json!({"op": "set_revision", "revision": REV1})).await;
    assert_eq!(switched["revision"], REV1);
    let before = call_compat(&client, &json!({"op": "status"})).await;
    assert_wire_fields(&before, REV1_RESPONSE_FIELDS, "rev1 status before unsupported");
    expect_unsupported_compat(&client, json!({"op": "v2_only", "value": "must-not-apply"}), "rev2").await;
    expect_unsupported_compat(&client, json!({"op": "unsupported"}), "unsupported").await;
    let after = call_compat(&client, &json!({"op": "status"})).await;
    assert_eq!(after, before, "unsupported operations must not change state");
    let resp = call_compat(&client, &Rev1Request { op: "record", value: "after-unsupported" }).await;
    assert_wire_fields(&resp, REV1_RESPONSE_FIELDS, "rev1 record after unsupported");
    assert_eq!(resp["seq"], 4);
    assert_eq!(resp["value"], "after-unsupported");

    let switched = call_compat(&client, &json!({"op": "set_revision", "revision": REV2})).await;
    assert_eq!(switched["revision"], REV2);
    let before = call_compat(&client, &json!({"op": "status"})).await;
    assert_wire_fields(&before, REV2_RESPONSE_FIELDS, "rev2 status before unsupported");
    expect_unsupported_compat(&client, json!({"op": "unsupported"}), "unsupported").await;
    let after = call_compat(&client, &json!({"op": "status"})).await;
    assert_eq!(after, before, "unsupported operations must not change state");
    let resp = call_compat(&client, &json!({"op": "v2_only", "value": "after"})).await;
    assert_wire_fields(&resp, REV2_RESPONSE_FIELDS, "rev2 v2_only after unsupported");
    assert_eq!(resp["seq"], 5);
    assert_eq!(resp["value"], "v2:after");

    expect_bad_auth(&endpoint, 1, &[0u8; 32]).await;
    expect_bad_auth(&endpoint, 2, &[0u8; 16]).await;
    client.shutdown().await;
}
