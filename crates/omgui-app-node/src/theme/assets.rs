use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageEncoder, ImageFormat};
use omgui_theme::{ICONS, ColorRole, TextRole, TokenSet, asset_paths, ground, hex_string, read_local, wire::WireTokens};
use resvg::{tiny_skia, usvg};
use serde::Serialize;
use ttf_parser::{Face, Tag, name_id};

const MAX_FONT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ICON_BYTES: u64 = 64 * 1024;
const MAX_ASSET_BYTES: usize = 28 * 1024 * 1024;
const MAX_FACES: u32 = 16;
const MAX_ASSETS: usize = 128;

#[derive(Serialize)]
pub(super) struct Asset {
    kind: &'static str,
    name: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    weight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    style: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stretch: Option<&'static str>,
}

struct Assets {
    items: Vec<Asset>,
    bytes: usize,
}

impl Assets {
    fn data_url(&mut self, mime: &str, bytes: &[u8]) -> Option<String> {
        if self.items.len() >= MAX_ASSETS || bytes.len() > MAX_ASSET_BYTES - self.bytes { return None; }
        self.bytes += bytes.len();
        Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
    }

    fn image(&mut self, kind: &'static str, name: String, mime: &str, bytes: &[u8]) -> bool {
        let Some(url) = self.data_url(mime, bytes) else { return false };
        self.items.push(Asset { kind, name, url, weight: None, style: None, stretch: None });
        true
    }
}

pub(super) fn collect(set: &TokenSet, profile_fonts: Option<&Path>, wire: &mut WireTokens, notices: &mut Vec<String>) -> Vec<Asset> {
    let mut assets = Assets { items: Vec::new(), bytes: 0 };
    if let Some(spec) = set.active_ground() { ground_assets(set, spec, wire, &mut assets, notices); }
    if let Some(dir) = &set.icon.dir { icons(dir, set.icon.stroke, &mut assets, notices); }
    fonts(set, profile_fonts, wire, &mut assets, notices);
    assets.items
}

fn ground_assets(set: &TokenSet, spec: &omgui_theme::GroundSpec, wire: &mut WireTokens, assets: &mut Assets, notices: &mut Vec<String>) {
    let mut samples = None;
    if let Some(path) = &spec.image {
        match read_local(path, ground::MAX_BYTES).map_err(|e| format!("can't read the ground image {}: {e}", path.display()))
            .and_then(|bytes| ground::decode(&bytes, path, ground::MAX_SIDE).map(|decoded| (bytes, decoded))) {
            Ok((bytes, decoded)) => {
                let name = wire.values["window.ground.image"].clone();
                let mime = match decoded.format { ImageFormat::Png => "image/png", ImageFormat::Jpeg => "image/jpeg", _ => "image/webp" };
                let included = if let Some(notice) = decoded.notice {
                    notices.push(notice);
                    let mut png = Vec::new();
                    let (w, h) = decoded.rgba.dimensions();
                    image::codecs::png::PngEncoder::new(&mut png).write_image(decoded.rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8).is_ok()
                        && assets.image("image", name, "image/png", &png)
                } else { assets.image("image", name, mime, &bytes) };
                if included { samples = Some(decoded.samples); }
                else { notices.push("The ground image exceeds the theme asset limit".into()); }
            }
            Err(error) => notices.push(error),
        }
    }
    if spec.min_contrast <= 0.0 { return; }
    let stops: Vec<_> = spec.gradient.as_ref().into_iter().flat_map(|g| &g.stops).map(|&(paint, _)| set.paint(paint)).collect();
    let verdict = ground::evaluate(&ground::Input {
        ground: set.color(ColorRole::Ground), backdrop: [if set.is_dark() { 0.0 } else { 1.0 }; 3],
        gradient: &stops, image: samples.as_deref().map(|samples| (samples, spec.opacity)),
        pattern: spec.pattern.as_ref().map(|p| set.paint(p.color)), tint: spec.tint.map(|t| set.paint(t)),
        text: set.color(ColorRole::Text), min: spec.min_contrast,
    });
    match verdict {
        ground::Verdict::Fine(_) => {}
        ground::Verdict::Tinted { tint, before, after } => {
            wire.values.insert("window.ground.tint".into(), hex_string(tint));
            wire.sources.insert("window.ground.tint".into(), "Automatic contrast".into());
            notices.push(format!("Ground tint adjusted for text contrast ({before:.2}:1 to {after:.2}:1)"));
        }
        ground::Verdict::Plain { before } => {
            wire.values.insert("window.plain".into(), "true".into());
            wire.sources.insert("window.plain".into(), "Automatic contrast".into());
            assets.items.clear();
            assets.bytes = 0;
            notices.push(format!("Plain background used: ground contrast is {before:.2}:1 and cannot reach {:.2}:1", spec.min_contrast));
        }
    }
}

fn icons(dir: &Path, stroke: Option<f32>, assets: &mut Assets, notices: &mut Vec<String>) {
    let paths = match asset_paths(dir, &["svg"]) {
        Ok(paths) => paths,
        Err(e) => { notices.push(format!("Can't scan the custom icon folder: {e}")); return; }
    };
    let lookup: BTreeMap<_, _> = paths.iter().filter_map(|path| Some((path.file_stem()?.to_str()?, path))).collect();
    let unknown: Vec<_> = lookup.keys().filter(|name| !ICONS.iter().any(|(known, _)| *known == **name)).copied().collect();
    if !unknown.is_empty() { notices.push(format!("Unknown custom icons ignored: {}", unknown.join(", "))); }
    let mut rendered = BTreeMap::new();
    for &(name, fallback) in ICONS {
        let Some(path) = lookup.get(name).or_else(|| fallback.and_then(|name| lookup.get(name))) else { continue };
        let png = rendered.entry(*path).or_insert_with(|| {
            let result = read_local(path, MAX_ICON_BYTES).map_err(|e| e.to_string()).and_then(|bytes| rasterize_icon(&bytes, stroke));
            match result {
                Ok(bytes) => Some(bytes),
                Err(e) => { notices.push(format!("Can't use custom icon `{name}`: {e}")); None }
            }
        });
        if let Some(png) = png && !assets.image("icon", name.into(), "image/png", png) {
            notices.push("Custom icons exceed the theme asset limit".into());
            break;
        }
    }
}

fn rasterize_icon(bytes: &[u8], stroke: Option<f32>) -> Result<Vec<u8>, String> {
    let svg = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let xml = roxmltree::Document::parse_with_options(svg, roxmltree::ParsingOptions { nodes_limit: 1024, ..Default::default() })
        .map_err(|e| e.to_string())?;
    // Accept basic, single-colour SVG geometry. In particular no external images,
    // embedded fonts, CSS, scripts, filters, or recursively referenced <use> nodes.
    if xml.root_element().tag_name().name() != "svg" || xml.descendants().filter(|n| n.is_element()).any(|n| {
        !matches!(n.tag_name().name(), "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "title" | "desc")
            || n.ancestors().take(34).count() > 32
    }) { return Err("expected simple SVG geometry".into()); }
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver { resolve_data: Box::new(|_, _, _| None), resolve_string: Box::new(|_, _| None) },
        ..Default::default()
    };
    let rewritten;
    let svg = if let Some(stroke) = stroke.filter(|&n| n != 2.0) {
        rewritten = svg.replace("stroke-width=\"2\"", &format!("stroke-width=\"{stroke}\""));
        &rewritten
    } else { svg };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| e.to_string())?;
    let mut pixmap = tiny_skia::Pixmap::new(128, 128).expect("fixed icon dimensions");
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = 128.0 / w.max(h);
    resvg::render(&tree, tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, (128.0 - w * scale) / 2.0, (128.0 - h * scale) / 2.0), &mut pixmap.as_mut());
    if !pixmap.pixels().iter().any(|p| p.alpha() != 0) { return Err("SVG has no visible geometry".into()); }
    pixmap.encode_png().map_err(|e| e.to_string())
}

static SYSTEM_FAMILIES: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    db.faces().flat_map(|face| face.families.iter().map(|(name, _)| name.to_lowercase())).collect()
});

fn fonts(set: &TokenSet, profile_fonts: Option<&Path>, wire: &mut WireTokens, assets: &mut Assets, notices: &mut Vec<String>) {
    let profile = match profile_fonts.map(|p| asset_paths(p, &["ttf", "otf", "ttc"])).transpose() {
        Ok(paths) => paths.unwrap_or_default(),
        Err(e) => { notices.push(format!("Can't scan active profile fonts: {e}")); Vec::new() }
    };
    let wanted: HashSet<_> = TextRole::ALL.iter().filter_map(|&r| omgui_theme::font_name(set.font(r))).map(str::to_lowercase).collect();
    let mut loaded = HashSet::new();
    let mut font_bytes = 0u64;
    'files: for path in profile.iter().chain(&set.fonts) {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let bytes = match read_local(path, MAX_FONT_BYTES) {
            Ok(bytes) => bytes,
            Err(e) => { notices.push(format!("Can't use font `{file}`: {e}")); continue; }
        };
        font_bytes += bytes.len() as u64;
        if font_bytes > 32 * 1024 * 1024 { notices.push("Bundled font files exceed 32 MiB".into()); break; }
        let count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1);
        if !(1..=MAX_FACES).contains(&count) { notices.push(format!("Can't use font `{file}`: too many faces")); continue; }
        for i in 0..count {
            let face = match Face::parse(&bytes, i) {
                Ok(face) => face,
                Err(e) => { notices.push(format!("Can't use font `{file}`: {e}")); continue; }
            };
            let Some(name) = family(&face, &wanted) else { notices.push(format!("Can't use font `{file}`: missing family name")); continue; };
            let sfnt;
            let data = if bytes.starts_with(b"ttcf") {
                let Some(data) = standalone_face(&bytes, i) else { notices.push(format!("Can't use font collection `{file}`")); continue; };
                sfnt = data;
                sfnt.as_slice()
            } else if bytes.starts_with(b"OTTO") || bytes.starts_with(b"\0\x01\0\0") || bytes.starts_with(b"true") {
                bytes.as_slice()
            } else { notices.push(format!("Can't use font `{file}`: unsupported font format")); continue; };
            let mime = if data.starts_with(b"OTTO") { "font/otf" } else { "font/ttf" };
            let Some(url) = assets.data_url(mime, data) else { notices.push("Fonts exceed the theme asset limit".into()); break 'files; };
            let variable = face.variation_axes().into_iter().find(|axis| axis.tag == Tag::from_bytes(b"wght"));
            let weight = variable.map_or_else(|| face.weight().to_number().to_string(), |axis| format!("{} {}", axis.min_value.clamp(1.0, 1000.0), axis.max_value.clamp(1.0, 1000.0)));
            let style = if face.is_oblique() { "oblique" } else if face.is_italic() { "italic" } else { "normal" };
            let stretch = ["ultra-condensed", "extra-condensed", "condensed", "semi-condensed", "normal", "semi-expanded", "expanded", "extra-expanded", "ultra-expanded"]
                [usize::from(face.width().to_number().clamp(1, 9) - 1)];
            loaded.insert(name.to_lowercase());
            assets.items.push(Asset { kind: "font", name, url, weight: Some(weight), style: Some(style), stretch: Some(stretch) });
        }
    }
    let mut missing = HashSet::new();
    for (role, actual) in TextRole::ALL.iter().map(|&r| (r.as_str(), r)).chain([("ui", TextRole::Body)]) {
        let Some(name) = omgui_theme::font_name(set.font(actual)) else { continue };
        if name.eq_ignore_ascii_case("Figtree") { continue; }
        let normalized = name.to_lowercase();
        if !loaded.contains(&normalized) && !SYSTEM_FAMILIES.contains(&normalized) {
            if missing.insert(normalized) { notices.push(format!("Font `{name}` isn't installed or bundled; using the default")); }
            let fallback = if actual == TextRole::Mono { "monospace" } else { "Figtree" };
            wire.values.insert(format!("font.{role}"), fallback.into());
            wire.values.insert(format!("font.{role}.family"), fallback.into());
        }
    }
}

fn family(face: &Face<'_>, wanted: &HashSet<String>) -> Option<String> {
    let mut first = None;
    for id in [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY] {
        for name in face.names().into_iter().filter(|n| n.name_id == id) {
            let Some(name) = name.to_string().filter(|name| !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)) else { continue };
            if wanted.contains(&name.to_lowercase()) { return Some(name); }
            if first.is_none() { first = Some(name); }
        }
    }
    first
}

// A TTC directory refers to tables using offsets into the collection. Write a standalone
// sfnt per face so the browser's FontFace does not have to select an index inside a TTC.
fn standalone_face(bytes: &[u8], index: u32) -> Option<Vec<u8>> {
    let read = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize);
    let at = read(12 + index as usize * 4)?;
    let header = bytes.get(at..at.checked_add(12)?)?;
    let count = usize::from(u16::from_be_bytes(header[4..6].try_into().ok()?));
    if count == 0 || count > 128 { return None; }
    let directory = at + 12;
    let directory_size = count * 16;
    let mut out = bytes.get(at..directory.checked_add(directory_size)?)?.to_vec();
    let mut head = None;
    for i in 0..count {
        let record = directory + i * 16;
        let offset = read(record + 8)?;
        let length = read(record + 12)?;
        let table = bytes.get(offset..offset.checked_add(length)?)?;
        let start = out.len();
        let end = start.checked_add(length)?.checked_add(3)? & !3;
        if end as u64 > MAX_FONT_BYTES { return None; }
        let new_offset = 12 + i * 16 + 8;
        out[new_offset..new_offset + 4].copy_from_slice(&(start as u32).to_be_bytes());
        out.extend_from_slice(table);
        out.resize(end, 0);
        if bytes.get(record..record + 4)? == b"head" && table.len() >= 12 { head = Some(start + 8); }
    }
    let head = head?;
    out[head..head + 4].fill(0);
    let sum = out.chunks_exact(4).fold(0u32, |sum, word| sum.wrapping_add(u32::from_be_bytes(word.try_into().expect("aligned font"))));
    out[head..head + 4].copy_from_slice(&0xb1b0afbau32.wrapping_sub(sum).to_be_bytes());
    Some(out)
}
