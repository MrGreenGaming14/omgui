use std::io;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::path::Path;

use rustix::net::sockopt::set_socket_nosigpipe;

use super::super::{Root, sandbox};
use super::wire::{Channel, DiffKind, MAX_REPLY, MAX_REQUEST, Reply, Request, Row, protocol};

pub fn serve() -> io::Result<()> {
    let socket = unsafe { OwnedFd::from_raw_fd(0) };
    set_socket_nosigpipe(&socket, true)?;
    let channel = Channel::new(socket.as_fd(), None);
    let Some(Request::Start { root }) = channel.recv_frame(MAX_REQUEST)? else {
        return Err(protocol("expected a start request"));
    };
    let root = match Root::open(Path::new(&root)) {
        Ok(root) => root,
        Err(error) => return channel.send_frame(&Reply::RootRefused { message: error.to_string() }, MAX_REPLY),
    };
    if let Err(error) = root.canonical_path().and_then(|path| sandbox::confine(&path)) {
        channel.send_frame(&Reply::Failed { message: error.to_string() }, MAX_REPLY)?;
        return Err(error);
    }
    channel.send_frame(&Reply::Ready, MAX_REPLY)?;
    while let Some(request) = channel.recv_frame::<Request>(MAX_REQUEST)? {
        match request {
            Request::Start { .. } => return Err(protocol("duplicate start request")),
            Request::Directory { segments } => {
                let reply = root.diff_directory(&segments).map_or_else(failure, |()| Reply::Ok);
                channel.send_frame(&reply, MAX_REPLY)?;
            }
            Request::List { segments, limit } => match root.diff_entries(&segments, limit) {
                Ok(entries) => send_rows(&channel, entries, MAX_REPLY)?,
                Err(error) => channel.send_frame(&failure(error), MAX_REPLY)?,
            },
            Request::Open { segments } => match root.file(&segments) {
                Ok(file) => {
                    channel.send_frame(&Reply::Ok, MAX_REPLY)?;
                    channel.send_marker(file.as_fd())?;
                }
                Err(error) => channel.send_frame(&failure(error), MAX_REPLY)?,
            },
        }
    }
    Ok(())
}

fn failure(error: io::Error) -> Reply {
    if error.kind() == io::ErrorKind::NotFound {
        Reply::Missing
    } else {
        Reply::Refused { message: error.to_string() }
    }
}

const ROWS_HEAD: &[u8] = br#"{"status":"rows","rows":["#;
const ROWS_TAIL: usize = br#"],"more":false}"#.len();

fn send_rows(channel: &Channel<'_>, entries: Vec<(String, DiffKind)>, cap: usize) -> io::Result<()> {
    let mut payload = ROWS_HEAD.to_vec();
    let mut batched = 0;
    for (name, kind) in entries {
        let row = serde_json::to_vec(&Row { name, kind })?;
        if batched > 0 && payload.len() + 1 + row.len() + ROWS_TAIL > cap {
            payload.extend_from_slice(br#"],"more":true}"#);
            channel.send_payload(&payload, cap)?;
            payload.truncate(ROWS_HEAD.len());
            batched = 0;
        }
        if batched > 0 {
            payload.push(b',');
        }
        payload.extend_from_slice(&row);
        batched += 1;
    }
    payload.extend_from_slice(br#"],"more":false}"#);
    channel.send_payload(&payload, cap)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::thread;

    use super::*;

    #[test]
    fn long_listings_are_split_into_frames_within_the_cap_and_reassemble_in_order() {
        let (helper, client) = UnixStream::pair().unwrap();
        let names: Vec<String> = (0..40).map(|index| format!("entry-{index:02}-\t\"quoted\"")).collect();
        let entries = names.iter().map(|name| (name.clone(), DiffKind::File)).collect();
        let sender = thread::spawn(move || send_rows(&Channel::new(helper.as_fd(), None), entries, 200));
        let channel = Channel::new(client.as_fd(), None);
        let (mut received, mut frames) = (Vec::new(), 0);
        loop {
            let Some(Reply::Rows { rows, more }) = channel.recv_frame(200).unwrap() else { panic!("expected rows") };
            frames += 1;
            assert!(!rows.is_empty() || !more);
            received.extend(rows.into_iter().map(|row| row.name));
            if !more {
                break;
            }
        }
        sender.join().unwrap().unwrap();
        assert!(frames > 5, "{frames} frames");
        assert_eq!(received, names);
    }
}
