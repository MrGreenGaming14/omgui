use super::*;
use omgui_contracts_base::surface::{Encoding, Rect};

fn frame(seq: u64, encoding: Encoding, keyframe: bool, len: usize) -> Frame {
    let region = Rect { x: 0, y: 0, width: 64, height: 32 };
    let data = (0..len).map(|i| (i * 7 + seq as usize) as u8).collect::<Vec<_>>().into();
    Frame { seq, captured_us: seq, input_seq: seq, width: 64, height: 32, region, encoding, keyframe, data }
}

fn datagrams(frame: &Frame, max: usize) -> Vec<Bytes> {
    let mut out = Vec::new();
    fragment(frame, max, |d| {
        out.push(d);
        Ok(())
    })
    .unwrap();
    out
}

#[test]
fn reassembly_orders_drops_and_waits_for_keyframes() {
    let original = frame(1, Encoding::Jpeg, true, 10_000);
    let mut parts = datagrams(&original, 1200);
    assert!(parts.len() == 9 && parts.iter().all(|d| d.len() <= 1200));
    parts.reverse();
    parts.insert(4, parts[2].clone());
    let mut r = Reassembler::new();
    let delivered: Vec<_> = parts.into_iter().filter_map(|d| r.push_datagram(d).frame).collect();
    assert_eq!(delivered, vec![original]);
    assert_eq!(fragment(&frame(1, Encoding::Png, true, 10), 20, |_| Ok(())).unwrap_err().code, Errc::Unsupported);
    let bogus = datagram(9, 3, 2, None, Bytes::new()).encode_to_vec();
    for junk in [bogus.into(), Bytes::from_static(&[0xff, 0xff, 0xff])] {
        assert_eq!(r.push_datagram(junk), Pushed::default());
    }

    let mut late = datagrams(&frame(2, Encoding::Jpeg, true, 2000), 600);
    let missing = late.remove(1);
    assert!(late.into_iter().all(|d| r.push_datagram(d).frame.is_none()));
    let f3 = frame(3, Encoding::Jpeg, true, 2000);
    let shown: Vec<_> = datagrams(&f3, 600).into_iter().filter_map(|d| r.push_datagram(d).frame).collect();
    assert_eq!(shown, vec![f3]);
    assert_eq!(r.push_datagram(missing), Pushed::default());
    assert_eq!(r.push_frame(frame(1, Encoding::Png, true, 100)), Pushed::default());
    let region = frame(5, Encoding::Png, false, 10);
    assert_eq!(r.push_frame(region.clone()), Pushed { frame: Some(region), request_keyframe: true });

    let mut r = Reassembler::new();
    let steps = [(1, false, false, false), (2, true, true, false), (3, false, true, false), (5, false, false, true)];
    let steps = steps.into_iter().chain([(6, false, false, false), (7, true, true, false), (8, false, true, false)]);
    for (seq, keyframe, shown, asks) in steps {
        let pushed = r.push_frame(frame(seq, Encoding::H264, keyframe, 50));
        assert_eq!((pushed.frame.is_some(), pushed.request_keyframe), (shown, asks), "frame {seq}");
    }
}
