use super::*;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test]
async fn grouped_processes_do_not_survive_their_desktop() {
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{sleep, timeout};

    const CASE: &str = "kit::proc::tests::grouped_processes_do_not_survive_their_desktop";
    const ROLE: &str = "OMGUI_TEST_GROUP_ROLE";
    const SOCKET: &str = "OMGUI_TEST_GROUP_SOCKET";
    let exe = std::env::current_exe().unwrap();
    match std::env::var(ROLE).as_deref() {
        Ok(role @ ("cli" | "worker")) => {
            let _descendant = (role == "cli").then(|| {
                std::process::Command::new(&exe).args(["--exact", CASE])
                    .env(ROLE, "worker").spawn().unwrap()
            });
            let mut connection = TcpStream::connect(std::env::var(SOCKET).unwrap()).await.unwrap();
            let (mut reader, mut writer) = connection.split();
            let _ = timeout(Duration::from_secs(45), tokio::io::copy(&mut reader, &mut writer)).await;
        }
        Ok("desktop") => {
            let mut cli = Command::new(&exe);
            cli.args(["--exact", CASE]).env(ROLE, "cli");
            let _session = spawn_piped(cli, true).unwrap();
            sleep(Duration::from_secs(45)).await;
        }
        _ => {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let socket = listener.local_addr().unwrap().to_string();
            let start = || async {
                let host = Command::new(&exe).args(["--exact", CASE])
                    .env(ROLE, "desktop").env(SOCKET, &socket).kill_on_drop(true)
                    .stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().unwrap();
                let (cli, _) = listener.accept().await.unwrap();
                let (descendant, _) = listener.accept().await.unwrap();
                (host, [cli, descendant])
            };
            timeout(Duration::from_secs(30), async {
                let (mut crashed, old_group) = start().await;
                let (mut peer, peer_group) = start().await;
                crashed.kill().await.unwrap(); // Abrupt termination bypasses desktop destructors.
                let (mut restarted, new_group) = start().await;
                for mut connection in old_group {
                    match connection.read(&mut [0]).await {
                        Ok(0) => {}
                        Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {}
                        result => panic!("expected the orphan connection to close, got {result:?}"),
                    }
                }
                for mut connection in peer_group.into_iter().chain(new_group) {
                    connection.write_u8(7).await.unwrap();
                    assert_eq!(connection.read_u8().await.unwrap(), 7);
                }
                peer.kill().await.unwrap();
                restarted.kill().await.unwrap();
            }).await.expect("the crashed desktop's entire group should exit promptly");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn grouped_child_cleanup_closes_inherited_pipes_after_leader_exit_or_stop() {
    for force_stop in [false, true] {
        let mut cmd = Command::new("/bin/sh");
        // The worker holds stdout open after the leader exits. Its timeout also
        // bounds the fixture lifetime if cleanup fails.
        cmd.args(["-c", "(printf 'ready\\n'; exec sleep 10) & read -r finish; exit 7"]);
        let Piped { mut child, mut stdin, stdout, .. } = spawn_piped(cmd, true).unwrap();
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        let limit = Duration::from_secs(3);
        tokio::time::timeout(limit, stdout.read_line(&mut line)).await.unwrap().unwrap();
        assert_eq!(line, "ready\n");
        if force_stop {
            child.stop();
        } else {
            stdin.write_all(b"finish\n").await.unwrap();
        }
        let status = tokio::time::timeout(limit, child.wait()).await.unwrap().unwrap();
        if force_stop {
            assert_eq!(status.signal(), Some(libc::SIGKILL));
        } else {
            assert_eq!(status.code(), Some(7));
        }
        assert_eq!(tokio::time::timeout(limit, stdout.read_to_end(&mut Vec::new())).await.unwrap().unwrap(), 0);
    }
}
