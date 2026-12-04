//! Renders the generated PPTX corpus (`scripts/pptx-corpus.py`) and, when LibreOffice is
//! installed, compares every slide against `soffice`'s PDF export rasterized by our PDF renderer.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use omgui_surfaces::docs::{open_pages, Format, Fonts, Paged, RenderOpts, Rgba};

const CORRUPT: &str = "corrupt-slide2.pptx";
const CORRUPT_PAGE: usize = 1;
const SCALE: f32 = 1.0;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pptx")
}

fn decks() -> Vec<PathBuf> {
    let mut decks: Vec<_> = std::fs::read_dir(fixtures())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "pptx"))
        .collect();
    decks.sort();
    assert!(decks.len() >= 11, "corpus missing; run scripts/pptx-corpus.py: {decks:?}");
    decks
}

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

fn render_all(deck: &dyn Paged, name: &str, fonts: &Fonts) -> Vec<Option<Rgba>> {
    (0..deck.page_count())
        .map(|i| {
            let result = deck.render(i, SCALE, fonts, &RenderOpts::default());
            if name == CORRUPT && i == CORRUPT_PAGE {
                return result.ok();
            }
            let image = result.unwrap_or_else(|e| panic!("{name} slide {}: {e}", i + 1));
            assert!(image.width > 0 && image.height > 0 && image.data.len() == (image.width * image.height * 4) as usize);
            assert!(image.data.chunks(4).any(|px| px != &image.data[..4]), "{name} slide {} rendered blank", i + 1);
            Some(image)
        })
        .collect()
}

#[test]
fn every_fixture_renders_and_the_corrupt_slide_is_a_notice() {
    let fonts = Fonts::system();
    for path in decks() {
        let name = name(&path);
        let deck = open_pages(Format::Pptx, &std::fs::read(&path).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(deck.page_count() > 0, "{name} has no pages");
        render_all(deck.as_ref(), &name, &fonts);
        for i in 0..deck.page_count() {
            let notices = deck.notices(i);
            if name == CORRUPT && i == CORRUPT_PAGE {
                assert!(!notices.is_empty(), "{name}: the truncated slide 2 must report a notice");
            } else {
                assert!(notices.is_empty(), "{name} slide {}: unexpected notices {notices:?}", i + 1);
            }
        }
        if name == CORRUPT {
            assert_eq!(deck.page_count(), 3, "the corrupt slide keeps its place in the deck");
        }
    }
}

/// Mean absolute per-channel difference in 0..=1 over the overlapping area, after compositing on white.
fn diff(a: &Rgba, b: &Rgba) -> f64 {
    let (w, h) = (a.width.min(b.width) as usize, a.height.min(b.height) as usize);
    let over_white = |c: u8, alpha: u8| f64::from(c) * f64::from(alpha) / 255.0 + 255.0 - f64::from(alpha);
    let mut total = 0.0;
    for y in 0..h {
        for x in 0..w {
            let (pa, pb) = ((y * a.width as usize + x) * 4, (y * b.width as usize + x) * 4);
            for c in 0..3 {
                total += (over_white(a.data[pa + c], a.data[pa + 3]) - over_white(b.data[pb + c], b.data[pb + 3])).abs();
            }
        }
    }
    total / (w * h * 3) as f64 / 255.0
}

#[test]
fn renders_match_libreoffice_within_tolerance() {
    if Command::new("soffice").arg("--version").output().is_err() {
        println!("SKIP pptx reference diff: `soffice` is not on PATH");
        return;
    }
    let tolerances: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixtures().join("tolerances.json")).unwrap()).unwrap();
    let out = std::env::temp_dir().join(format!("omgui-pptx-reference-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let fonts = Fonts::system();
    let mut failures = Vec::new();
    for path in decks() {
        let name = name(&path);
        if name == CORRUPT {
            continue;
        }
        let tolerance = tolerances[&name].as_f64().unwrap_or_else(|| panic!("tolerances.json has no entry for {name}"));
        let status = Command::new("soffice")
            .args(["--headless", "--convert-to", "pdf", "--outdir"])
            .arg(&out)
            .arg(&path)
            .env("HOME", &out) // private profile: works alongside a running LibreOffice
            .output()
            .unwrap();
        let pdf_path = out.join(name.replace(".pptx", ".pdf"));
        assert!(pdf_path.exists(), "soffice failed on {name}: {}", String::from_utf8_lossy(&status.stderr));
        let pdf = open_pages(Format::Pdf, &std::fs::read(&pdf_path).unwrap()).unwrap();
        let deck = open_pages(Format::Pptx, &std::fs::read(&path).unwrap()).unwrap();
        let ours = render_all(deck.as_ref(), &name, &fonts);
        // LibreOffice's PDF export leaves hidden slides out.
        let shown: Vec<usize> = (0..deck.page_count()).filter(|&i| pdf.page_count() == deck.page_count() || !deck.hidden(i)).collect();
        assert_eq!(shown.len(), pdf.page_count(), "{name}: slide count differs from LibreOffice's export");
        for (page, &slide) in shown.iter().enumerate() {
            let ours = ours[slide].as_ref().unwrap();
            let scale = ours.width as f32 / pdf.page_size(page).unwrap().width;
            let theirs = pdf.render(page, scale, &fonts, &RenderOpts::default()).unwrap();
            let d = diff(ours, &theirs);
            println!("{name} slide {}: diff {d:.4} (tolerance {tolerance})", slide + 1);
            if d > tolerance {
                failures.push(format!("{name} slide {}: {d:.4} > {tolerance}", slide + 1));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&out);
    assert!(failures.is_empty(), "renders differ from LibreOffice:\n{}", failures.join("\n"));
}

#[test]
fn large_deck_first_slide_is_fast() {
    let Ok(path) = std::env::var("PPTX_LARGE") else {
        println!("SKIP large deck timing: set PPTX_LARGE=path (scripts/pptx-corpus.py --large writes /tmp/pptx-large.pptx)");
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let fonts = Fonts::system();
    let start = Instant::now();
    let deck = open_pages(Format::Pptx, &bytes).unwrap();
    deck.render(0, SCALE, &fonts, &RenderOpts::default()).unwrap();
    let elapsed = start.elapsed();
    println!("{path}: {} slides, first slide in {elapsed:?}", deck.page_count());
    assert!(elapsed.as_secs_f32() < 2.0, "first slide of {path} took {elapsed:?}, the budget is 2 s");
}
