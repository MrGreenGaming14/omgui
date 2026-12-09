use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

fn set_icon(spec: IconSpec) {
    let mut t = (*crate::theme::tokens()).clone();
    t.icon = spec;
    crate::theme::set_active(t);
}

fn temp_dir() -> PathBuf {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "omgui-icons-test-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn no_icon_keys_keep_builtin_bytes() {
    set_icon(IconSpec { stroke: None, scale: 1.0, dir: None });
    for (i, name) in Icon::NAMES.iter().enumerate() {
        assert_eq!(icon_bytes(&crate::theme::tokens().icon, i).as_ref(), SVGS[i], "{name}");
    }
}

#[test]
fn stroke_rewrites_only_stroke_width_two() {
    set_icon(IconSpec { stroke: Some(1.5), scale: 1.0, dir: None });
    for (i, name) in Icon::NAMES.iter().enumerate() {
        let bytes = icon_bytes(&crate::theme::tokens().icon, i);
        assert_eq!(bytes.as_ref(), rewrite_stroke(SVGS[i], 1.5), "{name}");
        assert!(
            bytes.as_ref().windows(b"stroke-width=\"1.5\"".len()).any(|w| w == b"stroke-width=\"1.5\""),
            "{name}: stroke width not rewritten"
        );
    }
    // Explicit 2.0 equals the default: byte-identical.
    set_icon(IconSpec { stroke: Some(2.0), scale: 1.0, dir: None });
    for (i, name) in Icon::NAMES.iter().enumerate() {
        assert_eq!(icon_bytes(&crate::theme::tokens().icon, i).as_ref(), SVGS[i], "{name}");
    }
    assert_eq!(
        rewrite_stroke(b"<svg stroke-width=\"2\"><g stroke-width=\"2\"/></svg>", 1.25).as_slice(),
        b"<svg stroke-width=\"1.25\"><g stroke-width=\"1.25\"/></svg>"
    );
    assert_eq!(rewrite_stroke(b"<svg stroke-width=\"4\"/>", 1.0).as_slice(), b"<svg stroke-width=\"4\"/>");
}

#[test]
fn custom_dir_loads_files_and_falls_back_to_lucide() {
    let dir = temp_dir();
    fs::write(
        dir.join("check.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" stroke-width=\"2\"><path d=\"M0 0h24v24H0z\"/></svg>",
    )
    .unwrap();
    fs::write(dir.join("bogus.svg"), "<svg/>").unwrap();
    fs::write(dir.join("README.txt"), "not an icon").unwrap();
    set_icon(IconSpec { stroke: None, scale: 1.0, dir: Some(dir.clone()) });

    let custom = fs::read(dir.join("check.svg")).unwrap();
    assert_eq!(
        icon_bytes(&crate::theme::tokens().icon, Icon::Check as usize).as_ref(),
        custom.as_slice()
    );
    // Missing files fall back to the built-ins.
    assert_eq!(
        icon_bytes(&crate::theme::tokens().icon, Icon::Bot as usize).as_ref(),
        SVGS[Icon::Bot as usize]
    );
    assert_eq!(
        icon_bytes(&crate::theme::tokens().icon, Icon::X as usize).as_ref(),
        SVGS[Icon::X as usize]
    );

    // Unknown names produce one notice, drained on read.
    assert_eq!(
        icon_notices(),
        vec![format!("Icon set \"custom\" in {}: unknown icon file(s) ignored: bogus", dir.display())]
    );
    assert!(icon_notices().is_empty(), "notices are drained");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn custom_chat_does_not_replace_the_model_picker_glyph() {
    let dir = temp_dir();
    let spec = IconSpec { dir: Some(dir.clone()), ..IconSpec::default() };
    assert_eq!(icon_bytes(&spec, Icon::Chat as usize), icon_bytes(&spec, Icon::Sparkles as usize));
    fs::write(dir.join("sparkles.svg"), "<svg/>").unwrap();
    let sparkles = icon_bytes(&spec, Icon::Sparkles as usize);
    let fallback = icon_bytes(&spec, Icon::Chat as usize);
    let custom_chat = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0h12v8H4l-4 4z\"/></svg>";
    fs::write(dir.join("chat.svg"), custom_chat).unwrap();
    assert_eq!(fallback, sparkles);
    assert_eq!(icon_bytes(&spec, Icon::Chat as usize).as_ref(), custom_chat);
    assert_eq!(icon_bytes(&spec, Icon::Sparkles as usize), sparkles);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scale_multiplies_icon_sizes() {
    set_icon(IconSpec { stroke: None, scale: 1.5, dir: None });
    assert_eq!(scaled(16.0), 24.0);
    assert_eq!(scaled(1.0), 1.5);
    set_icon(IconSpec { stroke: Some(2.0), scale: 0.5, dir: None });
    assert_eq!(scaled(20.0), 10.0);
    assert_eq!(scaled(0.0), 0.0);
}
