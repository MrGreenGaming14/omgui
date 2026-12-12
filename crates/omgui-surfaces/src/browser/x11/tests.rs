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

#[cfg(feature = "remote-video")]
mod video {
    use super::*;
    use crate::proto::video::{LiveVideo, VideoSurface};
    use async_trait::async_trait;
    use omgui_contracts_base::surface::{Document, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
    use tokio::sync::broadcast;
    use tokio::time::timeout;

    #[async_trait]
    impl Surface for CaptureTarget {
        fn info(&self) -> SurfaceInfo {
            let uri = SurfaceUri::new("browser", "test").unwrap();
            SurfaceInfo { uri, name: "test".into(), width: 1, height: 1, mode: SurfaceMode::Pixel, mime: None }
        }

        fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
            self.subscribe()
        }

        async fn request_keyframe(&self) -> Result<()> {
            CaptureTarget::request_keyframe(self)
        }

        async fn input(&self, _: InputEvent) -> Result<()> { Err(x11("no input")) }
        async fn document(&self) -> Result<Document> { Err(x11("no document")) }
        async fn screenshot(&self) -> Result<Bytes> { Err(x11("no page")) }
    }

    #[tokio::test]
    async fn cached_video_releases_a_quiet_source_and_resumes_with_fresh_pixels() {
        let target = Arc::new(CaptureTarget::new(FrameFeed::new(4), Arc::new(Mutex::new((2, 1)))));
        let viewers = || target.demand.locked().feed().unwrap().viewers();
        let video = VideoSurface::new(target.clone(), Arc::new(LiveVideo::probe(None)), false).unwrap();
        let publish = |pixel, keyframe| {
            let region = Rect { x: 0, y: 0, width: if keyframe { 2 } else { 1 }, height: 1 };
            let data = Bytes::from(vec![pixel; 4 * region.width as usize]);
            target.demand.locked().feed().unwrap().publish(Frame {
                seq: 0, captured_us: 0, input_seq: 0, width: 2, height: 1, region, encoding: Encoding::Rgba, keyframe, data,
            });
        };
        assert_eq!(viewers(), 0);
        let direct = target.subscribe().unwrap();
        let mut first = video.frames().unwrap();
        let second = video.frames().unwrap();
        publish(1, true);
        assert_eq!(timeout(LIMIT, first.recv()).await.unwrap().unwrap().data[0], 1);
        drop(first);
        assert_eq!(viewers(), 2);
        drop(direct);
        assert_eq!(viewers(), 1);
        drop(second);
        timeout(LIMIT, async {
            while viewers() != 0 {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        publish(2, true);
        let mut returning = video.frames().unwrap();
        // A VM can publish a dirty rectangle before the requested snapshot.
        publish(3, false);
        publish(4, true);
        let fresh = timeout(LIMIT, returning.recv()).await.unwrap().unwrap();
        assert!(fresh.keyframe);
        assert_eq!(fresh.data[0], 4);
        target.stop();
        assert!(matches!(timeout(LIMIT, returning.recv()).await.unwrap(), Err(broadcast::error::RecvError::Closed)));
        assert!(matches!(video.frames(), Err(error) if error.code == Errc::Closed));
    }

    #[tokio::test]
    async fn inherited_encoder_cannot_turn_a_vm_patch_into_a_keyframe() {
        let target = Arc::new(CaptureTarget::new(FrameFeed::new(4), Arc::new(Mutex::new((64, 64)))));
        let video = VideoSurface::new(target.clone(), Arc::new(LiveVideo::probe(None)), true).unwrap();
        let stream = video.negotiate(&[Encoding::H264]).await.unwrap().unwrap();
        assert_eq!(stream.encoding, Encoding::H264);
        let mut frames = video.frames().unwrap();
        target.demand.locked().feed().unwrap().publish(Frame {
            seq: 0, captured_us: 1, input_seq: 0, width: 64, height: 64,
            region: Rect { x: 0, y: 0, width: 1, height: 1 },
            encoding: Encoding::Rgba, keyframe: false, data: Bytes::from_static(&[255; 4]),
        });
        target.stop();
        assert!(matches!(timeout(LIMIT, frames.recv()).await.unwrap(), Err(broadcast::error::RecvError::Closed)));
    }
}
