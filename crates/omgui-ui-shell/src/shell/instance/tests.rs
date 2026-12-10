use super::*;

#[tokio::test]
async fn aliases_activate_the_primary_but_other_data_dirs_start_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("a".repeat(120));
    let Launch::Primary(first) = primary(&data).unwrap() else { panic!("first launch did not own the directory") };
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(&data, &alias).unwrap();
    let other = temp.path().join("other");
    let Launch::Primary(_other) = primary(&other).unwrap() else { panic!("different data directory was blocked") };

    let second = tokio::task::spawn_blocking(move || primary(&alias));
    let listener = tokio::net::UnixListener::from_std(first.listener.try_clone().unwrap()).unwrap();
    let (mut stream, _) = tokio::time::timeout(RESPONSE_TIMEOUT, listener.accept()).await.unwrap().unwrap();
    stream.write_all(&[ACK]).await.unwrap();
    assert!(matches!(second.await.unwrap().unwrap(), Launch::Handled));
}

#[test]
fn a_stale_socket_does_not_prevent_restart() {
    let temp = tempfile::tempdir().unwrap();
    let Launch::Primary(first) = primary(temp.path()).unwrap() else { panic!("first launch failed") };
    drop(first);
    assert!(matches!(primary(temp.path()).unwrap(), Launch::Primary(_)));
}
