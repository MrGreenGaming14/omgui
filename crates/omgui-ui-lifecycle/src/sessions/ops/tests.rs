use super::parse_shell_command;

#[tokio::test]
async fn rewind_launch_holds_the_installation_until_the_adapter_is_ready() {
    use omgui_contracts_harness::SessionConfig;
    use omgui_updater::{TurnGate, Updater, UpdaterConfig, default_products};

    let root = tempfile::tempdir().unwrap();
    let products = default_products(semver::Version::new(1, 0, 0));
    let updater = Updater::open(UpdaterConfig::new(root.path(), products)).unwrap();
    let turns = TurnGate::default();
    let (ready, wait_ready) = tokio::sync::oneshot::channel();
    let launch = super::launch_session(Some((updater.clone(), "omp".into())), SessionConfig::default(), |_| async {
        wait_ready.await.unwrap();
        Ok(())
    });
    let mut launch = std::pin::pin!(launch);
    assert!(futures::poll!(&mut launch).is_pending());
    let mut update = std::pin::pin!(updater.swap("omp", &turns));
    assert!(futures::poll!(&mut update).is_pending(), "activation raced the adapter handshake");

    ready.send(()).unwrap();
    launch.await.unwrap();
    // No update was staged. Reaching that check proves activation acquired the lease.
    assert!(matches!(futures::poll!(&mut update), std::task::Poll::Ready(Err(_))));
}

#[test]
fn shell_prefix_parsing() {
    let cases = [
        ("!ls -la", Some(("ls -la", false))),
        ("!  git status ", Some(("git status", false))),
        ("!!echo secret", Some(("echo secret", true))),
        ("!!  pwd ", Some(("pwd", true))),
        ("!", None),
        ("!!", None),
        ("hello", None),
    ];
    for (input, expected) in cases {
        assert_eq!(parse_shell_command(input), expected, "{input}");
    }
}
