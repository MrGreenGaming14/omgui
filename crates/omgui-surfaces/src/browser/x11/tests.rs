use super::*;
use std::sync::mpsc::{self, RecvTimeoutError};

const LIMIT: Duration = Duration::from_secs(3);

#[test]
fn capture_parks_between_viewers_and_discards_in_flight_frames_on_reattach() {
    let target = Arc::new(CaptureTarget::new(FrameFeed::new(4), Arc::new(Mutex::new((1, 1)))));
    let (started, grabs) = mpsc::channel();
    let (finish, resume) = mpsc::channel();
    let worker = target.clone();
    let thread = std::thread::spawn(move || {
        worker.run(&Mutex::default(), Duration::ZERO, |width, height, keyframe| {
            started.send((width, height, keyframe)).unwrap();
            let pixel = resume.recv_timeout(LIMIT).unwrap();
            let region = Rect { x: 0, y: 0, width, height };
            let data = Bytes::from(vec![pixel; (width * height * 4) as usize]);
            Ok(Some(Frame { seq: 0, captured_us: 0, input_seq: 0, width, height, region, encoding: Encoding::Rgba, keyframe, data }))
        });
    });
    let idle = || assert_eq!(grabs.recv_timeout(Duration::from_millis(30)), Err(RecvTimeoutError::Timeout));
    idle();
    let first = target.subscribe().unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (1, 1, true));
    finish.send(1).unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (1, 1, false));
    drop(first);
    let mut second = target.subscribe().unwrap();
    finish.send(2).unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (1, 1, true));
    finish.send(3).unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (1, 1, false));
    let fresh = second.try_recv().unwrap();
    assert!(fresh.keyframe);
    assert_eq!(fresh.data[0], 3);
    drop(second);
    finish.send(4).unwrap();
    idle();
    target.request_keyframe().unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (1, 1, true));
    finish.send(5).unwrap();
    idle();
    target.resize(2, 1);
    idle();
    let third = target.subscribe().unwrap();
    assert_eq!(grabs.recv_timeout(LIMIT).unwrap(), (2, 1, true));
    drop(third);
    finish.send(6).unwrap();
    idle();
    target.stop();
    assert_eq!(grabs.recv_timeout(LIMIT), Err(RecvTimeoutError::Disconnected));
    thread.join().unwrap();
}

#[test]
fn capture_error_closes_the_feed_and_rejects_new_viewers() {
    let target = CaptureTarget::new(FrameFeed::new(4), Arc::new(Mutex::new((1, 1))));
    let mut frames = target.subscribe().unwrap();
    target.run(&Mutex::default(), Duration::ZERO, |_, _, _| Err(x11("GetImage failed")));
    assert!(matches!(frames.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Closed)));
    assert!(matches!(target.subscribe(), Err(error) if error.code == Errc::Closed));
    assert_eq!(target.request_keyframe().unwrap_err().code, Errc::Closed);
}
