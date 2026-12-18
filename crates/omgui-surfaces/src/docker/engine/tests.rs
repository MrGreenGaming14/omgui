use super::*;

#[test]
fn rejects_nonlocal_and_ambiguous_engine_endpoints() {
    for host in [
        "tcp://127.0.0.1:2375", "https://daemon.example:2376", "ssh://agent@daemon.example",
        "npipe:////other-host/pipe/docker_engine", "npipe:////localhost/pipe/docker_engine",
        "npipe:////./pipe/another/engine", "unix://daemon.example/run/docker.sock",
        "unix://relative.sock", "unix:////daemon.example/docker.sock", "unix:///a%2Fb.sock",
        "unix:///a.sock\0", "unix:///a.sock?forward=ssh",
    ] {
        let error = Endpoint::parse(host).unwrap_err();
        assert_eq!(error.code, Errc::Unsupported, "{host}");
        assert!(!error.msg.contains(host));
    }
    Endpoint::parse(DEFAULT_HOST).unwrap();
}

#[tokio::test]
async fn docker_context_precedence_rejects_remote_and_missing_contexts_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, host) in [("saved", DEFAULT_HOST), ("remote", "ssh://agent@daemon.example")] {
        let metadata = root.join("contexts/meta").join(Sha256::digest(name.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        tokio::fs::create_dir_all(&metadata).await.unwrap();
        tokio::fs::write(metadata.join("meta.json"), json!({"Name":name,"Endpoints":{"docker":{"Host":host}}}).to_string()).await.unwrap();
    }
    tokio::fs::write(root.join("config.json"), r#"{"currentContext":"saved"}"#).await.unwrap();

    assert_eq!(select_endpoint(Some(root), None, None).await.unwrap(), Endpoint::parse(DEFAULT_HOST).unwrap());
    assert_eq!(select_endpoint(Some(root), None, Some("remote")).await.unwrap_err().code, Errc::Unsupported);
    assert_eq!(select_endpoint(Some(root), Some("tcp://localhost:2375"), Some("saved")).await.unwrap_err().code, Errc::Unsupported);
    assert_eq!(select_endpoint(Some(root), Some(DEFAULT_HOST), Some("remote")).await.unwrap(), Endpoint::parse(DEFAULT_HOST).unwrap());
    assert_eq!(select_endpoint(Some(root), None, Some("../saved")).await.unwrap_err().code, Errc::NotFound);
}

#[test]
fn inspect_keeps_only_safe_fields_and_preserves_exposed_ports() {
    let id = "a".repeat(64);
    let raw = json!({
        "Id": id,
        "Name": "/test",
        "Config": { "Env": ["TOKEN=a-secret", "OTHER=42=a-secret", "TOKEN", "=a-secret"], "ExposedPorts": {"90/udp": {}}, "Cmd": ["a-secret"] },
        "State": {"Status": "running", "Running": true, "Error": "a-secret", "Health": {"Status":"healthy", "FailingStreak":2, "Log":[{"Output":"a-secret"}]}},
        "Mounts": [{"Type": "bind", "Source": "a-secret", "Destination": "/data", "RW": false}],
        "NetworkSettings": { "Ports": {"80/tcp": [{"HostIp":"127.0.0.1", "HostPort":"8080"}]} }
    });
    let response: InspectResponse = serde_json::from_value(raw).unwrap();
    let result = serde_json::to_value(response.sanitize().unwrap()).unwrap();
    assert_eq!(result, json!({
        "id": id, "name": "/test", "env_names": ["OTHER", "TOKEN"],
        "state": {"status":"running", "running":true, "health":{"status":"healthy", "failing_streak":2}},
        "mounts": [{"kind":"bind", "name":null, "destination":"/data", "writable":false}],
        "ports": [
            {"ip":"127.0.0.1", "private_port":80, "public_port":8080, "protocol":"tcp"},
            {"ip":null, "private_port":90, "public_port":null, "protocol":"udp"}
        ]
    }));
}

#[test]
fn multiplex_accepts_partial_headers_and_payloads_without_mixing_channels() {
    let mut decoder = Multiplex::default();
    let mut bytes = Bytes::from_static(b"\x01\x00\x00");
    assert!(decoder.take(&mut bytes).unwrap().is_none());
    let mut bytes = Bytes::from_static(b"\x00\x00\x00\x00\x04ou");
    assert_eq!(decoder.take(&mut bytes).unwrap(), Some((1, Bytes::from_static(b"ou"))));
    let mut bytes = Bytes::from_static(b"t!\x02\x00\x00\x00\x00\x00\x00\x03err");
    assert_eq!(decoder.take(&mut bytes).unwrap(), Some((1, Bytes::from_static(b"t!"))));
    assert_eq!(decoder.take(&mut bytes).unwrap(), Some((2, Bytes::from_static(b"err"))));
    let mut bytes = Bytes::from_static(b"\x03\x00\x00\x00\x00\x00\x00\x06secret");
    assert!(!decoder.take(&mut bytes).unwrap_err().msg.contains("secret"));
}

pub(in crate::docker) fn test_engine(path: PathBuf) -> Engine {
    #[cfg(unix)]
    let endpoint = Endpoint::Unix(path);
    #[cfg(windows)]
    let endpoint = Endpoint::Pipe(path);
    Engine { endpoint: Arc::new(endpoint), minor: MAX_API_MINOR, os: DaemonOs::Linux }
}

#[cfg(unix)]
pub(crate) type TestStream = tokio::net::UnixStream;
#[cfg(windows)]
pub(crate) type TestStream = tokio::net::windows::named_pipe::NamedPipeServer;

pub(crate) struct TestListener {
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl TestListener {
    pub(crate) fn bind(dir: &Path) -> (Self, PathBuf) {
        #[cfg(unix)]
        {
            let path = dir.join("engine.sock");
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            (Self { listener }, path)
        }
        #[cfg(windows)]
        {
            use std::sync::atomic::{AtomicU64, Ordering};
            use tokio::net::windows::named_pipe::ServerOptions;
            let _ = dir;
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!(r"\\.\pipe\omgui-docker-test-{}-{n}", std::process::id()));
            let next = ServerOptions::new().first_pipe_instance(true).create(&path).unwrap();
            (Self { path: path.clone(), next }, path)
        }
    }

    pub(crate) async fn accept(&mut self) -> TestStream {
        #[cfg(unix)]
        {
            self.listener.accept().await.unwrap().0
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            self.next.connect().await.unwrap();
            let replacement = ServerOptions::new().create(&self.path).unwrap();
            std::mem::replace(&mut self.next, replacement)
        }
    }
}

mod socket {
    use super::*;
    use serde_json::Value;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn expect(listener: &mut TestListener, route: &str) -> (TestStream, BTreeMap<String, String>, Vec<u8>) {
        let stream = listener.accept().await;
        let mut input = BufReader::new(stream);
        let mut line = String::new();
        input.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim_end(), format!("{route} HTTP/1.1"));
        let mut headers = BTreeMap::new();
        loop {
            line.clear();
            input.read_line(&mut line).await.unwrap();
            if line == "\r\n" { break; }
            let (key, value) = line.trim_end().split_once(':').unwrap();
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
        let length = headers.get("content-length").map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        input.read_exact(&mut body).await.unwrap();
        (input.into_inner(), headers, body)
    }

    async fn respond_json(mut stream: TestStream, status: &str, value: Value) {
        let body = value.to_string();
        let headers = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
    }

    #[tokio::test]
    async fn log_tail_respects_since_and_caps_total_output() {
        let dir = tempfile::tempdir().unwrap();
        let (mut listener, path) = TestListener::bind(dir.path());
        let engine = test_engine(path);
        let id: ContainerId = "a".repeat(64).parse().unwrap();
        let server = async {
            let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/containers/{id}/json")).await;
            respond_json(stream, "200 OK", json!({"Id": id})).await;
            let route = format!("GET /v1.52/containers/{id}/logs?stdout=1&stderr=1&tail=12&follow=0&since=1730000000");
            let (mut stream, _, _) = expect(&mut listener, &route).await;
            let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", OUTPUT_LIMIT + 1);
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(&vec![b'x'; OUTPUT_LIMIT + 1]).await.unwrap();
            stream.flush().await.unwrap();
        };
        let options = Logs { tail: Some(12), since: Some(1730000000) };
        let (result, ()) = tokio::join!(engine.read_logs(&id, options), server);
        let output = result.unwrap();
        assert_eq!(output.text, "x".repeat(OUTPUT_LIMIT));
        assert!(output.truncated);
    }

    #[tokio::test]
    async fn refuses_a_container_name_that_looks_like_the_requested_full_id() {
        let dir = tempfile::tempdir().unwrap();
        let (mut listener, path) = TestListener::bind(dir.path());
        let engine = test_engine(path);
        let id: ContainerId = "a".repeat(64).parse().unwrap();
        let server = async {
            let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/containers/{id}/json")).await;
            respond_json(stream, "200 OK", json!({"Id": "b".repeat(64)})).await;
            drop(listener);
        };
        let (result, ()) = tokio::join!(engine.lifecycle(&id, Lifecycle::Remove), server);
        assert_eq!(result.unwrap_err().code, Errc::Conflict);
    }

    #[tokio::test]
    async fn approved_shell_uses_a_bidirectional_upgrade_and_never_requests_elevation() {
        let dir = tempfile::tempdir().unwrap();
        let (mut listener, path) = TestListener::bind(dir.path());
        let engine = test_engine(path);
        let id: ContainerId = "a".repeat(64).parse().unwrap();
        let exec_id = "b".repeat(64);
        let server = async {
            let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/containers/{id}/json")).await;
            respond_json(stream, "200 OK", json!({"Id": id})).await;
            let (stream, _, body) = expect(&mut listener, &format!("POST /v1.52/containers/{id}/exec")).await;
            let create: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(create, json!({"Cmd":["/bin/sh"],"AttachStdin":true,"AttachStdout":true,"AttachStderr":true,"Tty":true,"Privileged":false,"Env":["TERM=xterm-256color"],"ConsoleSize":[30,107]}));
            respond_json(stream, "201 Created", json!({"Id":exec_id})).await;
            let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/exec/{exec_id}/json")).await;
            respond_json(stream, "200 OK", json!({"ContainerID":id,"Running":false,"ExitCode":null})).await;
            let (mut stream, headers, body) = expect(&mut listener, &format!("POST /v1.52/exec/{exec_id}/start")).await;
            assert_eq!(headers["upgrade"], "tcp");
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"Detach":false,"Tty":true,"ConsoleSize":[30,107]}));
            stream.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\nready").await.unwrap();
            stream.flush().await.unwrap();
            let mut input = [0; 5];
            stream.read_exact(&mut input).await.unwrap();
            assert_eq!(&input, b"hello");
        };
        let client = async {
            let mut stream = engine.shell(&id, 30, 107).await.unwrap();
            let mut output = [0; 5];
            stream.read_exact(&mut output).await.unwrap();
            assert_eq!(&output, b"ready");
            stream.write_all(b"hello").await.unwrap();
            stream.flush().await.unwrap();
        };
        tokio::join!(client, server);
    }

    #[tokio::test]
    async fn run_command_polls_exec_inspect_when_running_once_after_stream_eof() {
        let dir = tempfile::tempdir().unwrap();
        let (mut listener, path) = TestListener::bind(dir.path());
        let engine = test_engine(path);
        let id: ContainerId = "a".repeat(64).parse().unwrap();
        let exec_id = "b".repeat(64);
        let server = tokio::spawn({
            let id = id.clone();
            async move {
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/containers/{id}/json")).await;
                respond_json(stream, "200 OK", json!({"Id": id})).await;
                let (stream, _, _) = expect(&mut listener, &format!("POST /v1.52/containers/{id}/exec")).await;
                respond_json(stream, "201 Created", json!({"Id": exec_id})).await;
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/exec/{exec_id}/json")).await;
                respond_json(stream, "200 OK", json!({"ContainerID": id, "Running": false, "ExitCode": null})).await;
                let (mut stream, _, _) = expect(&mut listener, &format!("POST /v1.52/exec/{exec_id}/start")).await;
                stream.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n\x01\x00\x00\x00\x00\x00\x00\x03ok\n").await.unwrap();
                stream.flush().await.unwrap();
                drop(stream);
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/exec/{exec_id}/json")).await;
                respond_json(stream, "200 OK", json!({"ContainerID": id, "Running": true, "ExitCode": null})).await;
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/exec/{exec_id}/json")).await;
                respond_json(stream, "200 OK", json!({"ContainerID": id, "Running": false, "ExitCode": 7})).await;
            }
        });
        let argv = vec!["echo".to_owned(), "ok".to_owned()];
        let output = engine.run_command(&id, &argv).await.unwrap();
        server.await.unwrap();
        assert_eq!(output.stdout, "ok\n");
        assert_eq!(output.stderr, "");
        assert!(!output.truncated);
        assert_eq!(output.exit_code, 7);
    }
}
