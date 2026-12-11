use super::*;
use iced::{Event, Point, Size, keyboard, mouse};

#[test]
fn prose_in_table_cells_wraps_inside_the_transcript_width() {
    let source = "| Area | Issues |\n|---|---|\n| Docker | Read the report for the full context and check whether the scrolling behavior hides the rest of this description. |\n| Desktop | [Short description.](https://example.com) |\n";
    let streamed = Streamed::new(source);
    let bounds = |width| {
        let look = Look::new(&tokens());
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(width, 400.0), view(&streamed, source, look, None));
        let cell = ui.find("Read the report for the full context and check whether the scrolling behavior hides the rest of this description.").unwrap().bounds();
        let next = ui.find("Short description.").unwrap().bounds();
        assert!(cell.x + cell.width <= width && cell.y + cell.height <= next.y);
        assert_eq!(cell.x, next.x, "rows align in the same column");
        ui.click("Short description.").unwrap();
        assert!(ui.into_messages().any(|message| message == Message::Link("https://example.com".into())));
        cell
    };
    assert!(bounds(340.0).height > bounds(840.0).height, "the narrower table wraps into taller rows");
}

#[test]
fn code_selection_and_copy_exclude_line_numbers() {
    let raw = "fn main() {\n    let café = \"🦀 Unicode and trailing spaces remain intact while this long string makes the code block scroll horizontally beside its fixed gutter\";  \n\n    println!(\"{café}\");\n}\n";
    let look = Look::new(&omgui_ui_kit::theme::builtin_tokens(omgui_ui_kit::theme::Variant::Dark));
    for (language, source, raw) in [
        ("rust", format!("```rust\n{raw}"), raw),
        ("rust", format!("```rust\n{raw}```"), raw),
        ("unknown", format!("```unknown\n{raw}```"), raw),
        ("", format!("```\n{raw}```"), raw),
        ("go", "- x\n  ```go\n  func main() {\n\té()\n  }\n  ```".into(), "func main() {\n  é()\n}\n"),
    ] {
        let mut streamed = Streamed::default();
        for (index, ch) in source.char_indices() {
            let end = index + ch.len_utf8();
            streamed.append(&source[..end], &source[index..end]);
        }
        for target in ["gutter", "code", "last line"] {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 480.0), view(&streamed, &source, look, None));
            ui.find(if language.is_empty() { "text" } else { language }).unwrap();
            let bounds = ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Text { bounds, content, .. }
                    if content.starts_with(if target == "gutter" { "1\n2\n3" } else { "f" }) => Some(bounds),
                _ => None,
            }).unwrap();
            let y = if target == "last line" { bounds.y + bounds.height - 1.0 } else { bounds.y + 1.0 };
            ui.point_at(Point::new(bounds.x + 1.0, y));
            ui.simulate([Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
            let end = if target == "last line" { Point::new(bounds.x + 20.0, y) } else { Point::new(bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0) };
            ui.point_at(end);
            ui.simulate([
                Event::Mouse(mouse::Event::CursorMoved { position: end }),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Character("c".into()), modified_key: keyboard::Key::Character("c".into()),
                    physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
                    location: keyboard::Location::Standard, modifiers: keyboard::Modifiers::COMMAND, repeat: false, text: None,
                }),
            ]);
            ui.click("Copy code block").unwrap();
            let copied: Vec<_> = ui.into_messages().filter_map(|message| if let Message::Copy(text) = message { Some(text) } else { None }).collect();
            let expected = match target { "gutter" => vec![raw], "last line" => vec!["}", raw], _ => vec![raw.strip_suffix('\n').unwrap(), raw] };
            assert_eq!(copied, expected, "language={language:?}, target={target}, source={source:?}");
        }
    }
}

#[test]
fn streamed_image_keeps_alt_code_and_surrounding_links_independent() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("chart.png"), b"fixture").unwrap();
    let chunks = [
        "[Before](chart.png) ![**Diagram** `legend`](chart",
        ".png)",
        " [After](chart.png)",
        "\n\n`![Literal image](chart.png)`",
        "\n\n```text\n![Fenced image](chart.png)\n```",
    ];
    let (mut source, mut streamed) = (String::new(), Streamed::default());
    for chunk in chunks {
        source.push_str(chunk);
        streamed.append(&source, chunk);
    }
    let root = Some(dir.path());
    let look = Look::new(&tokens());
    let mut ui = iced_test::simulator(view(&streamed, &source, look, root));
    for text in ["Diagram", "legend", "![Literal image](chart.png)"] {
        ui.find(text).unwrap();
    }
    // The parser places the leading link in the same rich-text run as the alt.
    // Click the first glyph rather than the center of the whole text run.
    let before = ui.find("Before").unwrap().bounds();
    ui.point_at(Point::new(before.x + 3.0, before.center().y));
    ui.simulate(iced_test::simulator::click());
    ui.click("After").unwrap();
    ui.click("Open chart.png").unwrap();
    ui.click("Copy code block").unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [
        Message::Link("chart.png".into()),
        Message::Link("chart.png".into()),
        Message::OpenImage("chart.png".into()),
        Message::Copy("![Fenced image](chart.png)\n".into()),
    ]);
}

#[test]
fn streamed_image_retains_settled_paragraphs_and_links() {
    let chunks = [
        "> [Before](before.md) ![Diagram](chart",
        ".png)",
        " [After](after.md)\r",
        "\n> Second line\n\nFirst paragraph",
        "\n\nSecond paragraph",
    ];
    let (mut source, mut streamed) = (String::new(), Streamed::default());
    for chunk in chunks {
        source.push_str(chunk);
        streamed.append(&source, chunk);
    }
    let style = Look::new(&tokens()).markdown.style;
    let alt = |streamed: &Streamed| {
        let mut images = streamed.items().flat_map(|item| match item {
            Item::Quote(items) => items.as_slice(),
            _ => std::slice::from_ref(item),
        }).filter_map(|item| match item {
            Item::Image { url, alt, .. } => Some((url, alt)),
            _ => None,
        });
        let (url, alt) = images.next().unwrap();
        assert_eq!(url, "chart.png");
        assert!(images.next().is_none(), "one source image must render once");
        alt.spans(style)
    };
    // Iced caches these spans on the parsed Text. Their identity detects a
    // reparse even when it happens to generate identical visible output.
    let first_alt = alt(&streamed);
    assert!(first_alt.iter().any(|s| &*s.text == "Before" && s.link.as_deref() == Some("before.md")));
    for i in 0..64 {
        let chunk = format!("\n\nParagraph {i}");
        source.push_str(&chunk);
        streamed.append(&source, &chunk);
        assert!(std::sync::Arc::ptr_eq(&first_alt, &alt(&streamed)), "settled image reparsed at paragraph {i}");
    }

    let Item::Quote(items) = streamed.items().next().unwrap() else { panic!("expected the image's quote") };
    let Item::Paragraph(after) = items.last().unwrap() else { panic!("expected text after the image") };
    let after = after.spans(style);
    assert!(after.iter().any(|s| &*s.text == "After" && s.link.as_deref() == Some("after.md")));
    assert!(after.iter().any(|s| &*s.text == "\n"), "a split CRLF remains a hard break");
    assert!(after.iter().any(|s| &*s.text == "Second line"));
    let Item::Paragraph(last) = streamed.items().last().unwrap() else { panic!("expected the final paragraph") };
    assert_eq!(&*last.spans(style)[0].text, "Paragraph 63");
}

#[test]
fn streamed_and_reopened_images_match_after_metadata_closes() {
    fn targets(streamed: &Streamed) -> Vec<&str> {
        streamed.items().filter_map(|item| match item {
            Item::Image { url, .. } => Some(url.as_str()),
            _ => None,
        }).collect()
    }

    for (open, close) in [("---", "---"), ("---", "..."), ("+++", "+++")] {
        let mut source = String::from("![Cover](cover.png)");
        let mut streamed = Streamed::new(&source);
        for chunk in [
            format!("\n\n{open}\n![Diagram](chart.png)\n\nCaption"),
            format!("\n{close}\n\nDone\n\n![Outside](outside.png)"),
        ] {
            source.push_str(&chunk);
            streamed.append(&source, &chunk);
        }

        let reopened = Streamed::new(&source);
        assert_eq!(targets(&reopened), ["cover.png", "outside.png"], "{open}…{close}");
        assert_eq!(targets(&streamed), targets(&reopened), "{open}…{close}");
    }
}

#[test]
fn streamed_image_keeps_reference_definitions_in_scope() {
    let (mut source, mut streamed) = (String::new(), Streamed::default());
    for chunk in [
        "![Diagram](chart.png)\n\n[Before][file]",
        "\n\nAnother paragraph\n\nA later paragraph",
        "\n\n[file]: notes.md",
        "\n\n[After][file]",
    ] {
        source.push_str(chunk);
        streamed.append(&source, chunk);
    }
    let style = Look::new(&tokens()).markdown.style;
    let links: Vec<_> = streamed.items().filter_map(|item| match item {
        Item::Paragraph(text) => text.spans(style).iter().find_map(|span| {
            span.link.as_ref().map(|link| (span.text.to_string(), link.clone()))
        }),
        _ => None,
    }).collect();
    assert_eq!(links, [("Before".to_owned(), "notes.md".to_owned()), ("After".to_owned(), "notes.md".to_owned())]);
}

#[test]
fn unavailable_images_name_only_the_sanitized_file_and_offer_no_open() {
    let dir = tempfile::tempdir().unwrap();
    let source = "![Moon diagram](hidden-folder/moon%0A%E2%80%AE.png)\n\n![Remote image](https://example.test/moon.png)";
    let streamed = Streamed::new(source);
    let look = Look::new(&tokens());
    let mut ui = iced_test::simulator(view(&streamed, source, look, Some(dir.path())));
    ui.click("Image unavailable: moon.png").unwrap();
    ui.click("Remote image").unwrap();
    assert!(ui.find("Open moon.png").is_err());
    assert_eq!(ui.into_messages().next(), None);
}
