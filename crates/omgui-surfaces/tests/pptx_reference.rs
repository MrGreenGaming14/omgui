//! Correctness probes for the generated PPTX corpus (`scripts/pptx-corpus.py`).
//! Run the LibreOffice comparison and large-deck timing by name with `--ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use omgui_surfaces::docs::{DataQuery, Fonts, Format, LinkTarget, Paged, RenderOpts, Rgba, open_pages, raster::Color};

const CORRUPT: &str = "corrupt-slide2.pptx";
const CORRUPT_PAGE: usize = 1;
const CORPUS: &[(&str, usize)] = &[
    ("animations.pptx", 4),
    ("charts.pptx", 5),
    ("connectors.pptx", 1),
    (CORRUPT, 3),
    ("fills.pptx", 2),
    ("groups.pptx", 1),
    ("pictures-links.pptx", 3),
    ("shapes.pptx", 2),
    ("tables.pptx", 2),
    ("text.pptx", 3),
    ("theme.pptx", 2),
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pptx")
}

fn open_deck(dir: &Path, name: &str) -> Box<dyn Paged> {
    let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}; run scripts/pptx-corpus.py"));
    open_pages(Format::Pptx, &bytes).unwrap_or_else(|e| panic!("{name}: {e}"))
}

#[test]
fn corpus_page_order_notices_and_representative_pixels() {
    let dir = fixtures();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| Path::new(n).extension().is_some_and(|e| e == "pptx"))
        .collect();
    names.sort_unstable();
    assert!(names.iter().map(|n| n.as_os_str()).eq(CORPUS.iter().map(|(name, _)| std::ffi::OsStr::new(name))),
        "corpus differs from manifest; run scripts/pptx-corpus.py: {names:?}");

    let fonts = Fonts::none();
    for &(name, count) in CORPUS {
        let deck = open_deck(&dir, name);
        assert_eq!(deck.page_count(), count, "{name}");
        for i in 0..count {
            let notices = deck.notices(i);
            if name == CORRUPT && i == CORRUPT_PAGE {
                assert!(matches!(notices.as_slice(), [notice] if notice.starts_with("slide could not be read: invalid PPTX file: ppt/slides/slide2.xml")), "{notices:?}");
            } else {
                assert!(notices.is_empty(), "{name} slide {}: unexpected notices {notices:?}", i + 1);
            }
        }
        match name {
            "theme.pptx" => {
                let image = deck.render_page(0, 0.25, &fonts).unwrap();
                assert_eq!((image.width, image.height), (180, 135));
                // Inside the first accent-1 swatch; then outside all swatches.
                assert_eq!(image.pixel(10, 31), Some([0x4F, 0x81, 0xBD, 255]));
                assert_eq!(image.pixel(3, 31), Some([255; 4]));
            }
            "pictures-links.pptx" => {
                assert_eq!([deck.hidden(0), deck.hidden(1), deck.hidden(2)], [false, true, false]);
                let links = deck.links(0);
                assert!(links.iter().any(|link| link.target == LinkTarget::Page(2)), "{links:?}");
                assert!(links.iter().any(|link| matches!(&link.target, LinkTarget::Url(url) if url == "https://example.com/omgui")), "{links:?}");
            }
            CORRUPT => {
                let mut opts = RenderOpts::default();
                opts.palette.text = Color([255, 0, 255, 255]);
                let broken = deck.render(CORRUPT_PAGE, 0.25, &fonts, &opts).unwrap();
                assert_eq!((broken.width, broken.height), (180, 135));
                assert!(broken.data.chunks_exact(4).any(|px| px[0] == 255 && px[1] < 230 && px[2] == 255),
                    "the placeholder must draw the error text");
                assert_eq!(broken.pixel(81, 63), Some([255; 4]));

                let next = deck.query(&DataQuery::Text { page: Some(2) }).unwrap().unwrap();
                assert_eq!(next["title"].as_str(), Some("Slide 3"));
                let next = deck.render_page(2, 0.25, &fonts).unwrap();
                let [r, _, b, a] = next.pixel(81, 63).unwrap();
                assert!(b > r && a == 255, "the blue oval on slide 3 did not render");
            }
            _ => {}
        }
    }
}

/// Mean absolute per-channel difference in 0..=1 after compositing on white.
fn diff(a: &Rgba, b: &Rgba) -> f64 {
    let over_white = |c: u8, alpha: u8| f64::from(c) * f64::from(alpha) / 255.0 + 255.0 - f64::from(alpha);
    let mut total = 0.0;
    for (a, b) in a.data.chunks_exact(4).zip(b.data.chunks_exact(4)) {
        for c in 0..3 {
            total += (over_white(a[c], a[3]) - over_white(b[c], b[3])).abs();
        }
    }
    total / (f64::from(a.width) * f64::from(a.height) * 3.0 * 255.0)
}

#[test]
#[ignore = "requires LibreOffice (soffice) on PATH"]
fn renders_match_libreoffice_within_tolerance() {
    let dir = fixtures();
    let tolerances: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("tolerances.json")).unwrap()).unwrap();
    let out = tempfile::tempdir().unwrap();
    let names = CORPUS.iter().map(|&(name, _)| name).filter(|&name| name != CORRUPT);
    let status = Command::new("soffice")
        .args(["--headless", "--convert-to", "pdf", "--outdir"])
        .arg(out.path())
        .args(names.clone().map(|name| dir.join(name)))
        .env("HOME", out.path()) // private profile: works alongside a running LibreOffice
        .env("XDG_CONFIG_HOME", out.path())
        .output()
        .expect("install LibreOffice and put `soffice` on PATH");
    assert!(status.status.success(), "soffice: {}", String::from_utf8_lossy(&status.stderr));

    let fonts = Fonts::system();
    let mut failures = Vec::new();
    for name in names {
        let tolerance = tolerances[name].as_f64().unwrap_or_else(|| panic!("tolerances.json has no entry for {name}"));
        let pdf_path = out.path().join(Path::new(name).with_extension("pdf"));
        let bytes = std::fs::read(&pdf_path).unwrap_or_else(|e| {
            panic!("soffice failed on {name}: {e}\n{}", String::from_utf8_lossy(&status.stderr))
        });
        let pdf = open_pages(Format::Pdf, &bytes).unwrap();
        let deck = open_deck(&dir, name);
        // LibreOffice versions that omit hidden slides still export the visible ones in order.
        let includes_hidden = pdf.page_count() == deck.page_count();
        assert!(includes_hidden || pdf.page_count() == (0..deck.page_count()).filter(|&i| !deck.hidden(i)).count(),
            "{name}: slide count differs from LibreOffice's export");
        let mut page = 0;
        for slide in 0..deck.page_count() {
            let ours = deck.render_page(slide, 1.0, &fonts).unwrap_or_else(|e| panic!("{name} slide {}: {e}", slide + 1));
            assert!(ours.data.chunks_exact(4).any(|px| px != &ours.data[..4]), "{name} slide {} rendered blank", slide + 1);
            if !includes_hidden && deck.hidden(slide) {
                continue;
            }
            let scale = ours.width as f32 / pdf.page_size(page).unwrap().width;
            let theirs = pdf.render_page(page, scale, &fonts).unwrap();
            assert_eq!((ours.width, ours.height), (theirs.width, theirs.height), "{name} slide {} dimensions", slide + 1);
            let d = diff(&ours, &theirs);
            println!("{name} slide {}: diff {d:.4} (tolerance {tolerance})", slide + 1);
            if d > tolerance {
                failures.push(format!("{name} slide {}: {d:.4} > {tolerance}", slide + 1));
            }
            page += 1;
        }
    }
    assert!(failures.is_empty(), "renders differ from LibreOffice:\n{}", failures.join("\n"));
}

#[test]
#[ignore = "manual timing: generate a deck with scripts/pptx-corpus.py --large and set PPTX_LARGE"]
fn large_deck_first_slide_is_fast() {
    let path = PathBuf::from(std::env::var_os("PPTX_LARGE").expect("set PPTX_LARGE to the generated deck path"));
    let bytes = std::fs::read(&path).unwrap();
    let fonts = Fonts::system();
    let start = Instant::now();
    let deck = open_pages(Format::Pptx, &bytes).unwrap();
    let open = start.elapsed();
    deck.render_page(0, 1.0, &fonts).unwrap();
    let elapsed = start.elapsed();
    println!("{}: {} slides, open {open:?}, first render {:?}, total {elapsed:?}", path.display(), deck.page_count(), elapsed - open);
    assert!(elapsed.as_secs_f32() < 2.0, "first slide of {} took {elapsed:?}, the budget is 2 s", path.display());
}
