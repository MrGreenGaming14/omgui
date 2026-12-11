use super::*;
use iced::{Event, Point, Size, keyboard, mouse};

#[test]
fn prose_in_table_cells_wraps_inside_the_transcript_width() {
    let source = "| Area | Issues |\n|---|---|\n| Docker | Read the report for the full context and check whether the scrolling behavior hides the rest of this description. |\n| Desktop | [Short description.](https://example.com) |\n";
    let streamed = Streamed::new(source);
    let bounds = |width| {
        let look = Look::new(&tokens());
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(width, 400.0), view(&streamed, source, look, None, NodeId::DOCUMENT, None));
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
        for (index, ch) in source.char_indices() { streamed.push(&source[index..index + ch.len_utf8()]); }
        for target in ["gutter", "code", "last line"] {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 480.0), view(&streamed, &source, look, None, NodeId::DOCUMENT, None));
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
fn mermaid_preview_routes_the_fence_and_copy_retains_its_original_whitespace() {
    use iced_test::selector::{Candidate, Target};

    let source = "```math\na + b\n```\n\n$$c + d$$\n\n```mermaidish\nnot a diagram\n```\n\n> ~~~MeRmAiD title\r\n> flowchart LR  \r\n> \r\n>   A --> B \t\r\n> ~~~\r\n";
    let streamed = Streamed::new(source);
    let look = Look::new(&tokens());
    let node = NodeId(42);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 560.0), view(&streamed, source, look, None, node, None));
    let header = ui.find("MeRmAiD title").unwrap().bounds();
    for caption in ["Preview diagram", "Copy code block"] {
        ui.click(move |candidate: Candidate<'_>| match candidate {
            Candidate::Text { content, bounds, .. } if content == caption && (bounds.y - header.y).abs() < header.height => Some(Target::from(candidate)),
            _ => None,
        }).unwrap();
    }
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [
        Message::Diagram(DiagramMessage::Show { node, block: 1 }),
        Message::Copy("flowchart LR  \r\n\r\n  A --> B \t\r\n".into()),
    ]);

    let source = "Mermaid syntax in prose.\n\n```mermaidish\nflowchart LR\nA --> B\n```\n\n```text\nmermaid\n```";
    let streamed = Streamed::new(source);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 400.0), view(&streamed, source, look, None, node, None));
    assert!(ui.find("Preview diagram").is_err());
    ui.find("Copy code block").unwrap();
}

#[test]
fn mermaid_preview_source_limit_counts_utf8_and_original_crlf() {
    let raw = format!("{}\r\n", "é".repeat((MAX_SOURCE_BYTES - 2) / 2));
    let source = format!("> ```mermaid\r\n> {raw}> ```\r\n");
    assert_eq!(mermaid_source(&source, 0).unwrap().text.as_deref(), Ok(raw.as_str()));

    let source = format!("> ```mermaid\r\n> x{raw}> ```\r\n");
    assert_eq!(mermaid_source(&source, 0).unwrap().text, Err(TOO_LARGE));
}
