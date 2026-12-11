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
fn wide_markdown_table_opens_file_link_and_copies_to_cell_edge() {
    let source = "[prose link](w3-note.txt)\n\n\
                  | A | B | C | D | E | F | G | H |\n\
                  |---|---|---|---|---|---|---|---|\n\
                  | alpha | beta | gamma | [note](w3-note.txt) | epsilon | zeta | eta | theta |\n";
    let folder = tempfile::tempdir().unwrap();
    let note = folder.path().join("w3-note.txt");
    std::fs::write(&note, "a local note").unwrap();
    let streamed = Streamed::new(source);
    let look = Look::new(&tokens());
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(700.0, 400.0),
        view(&streamed, source, look, Some(folder.path())));
    let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
    let copy = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("c".into()), modified_key: keyboard::Key::Character("c".into()),
        physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
        location: keyboard::Location::Standard, modifiers: keyboard::Modifiers::COMMAND, repeat: false, text: None,
    });

    ui.click("prose link").unwrap();
    let link = ui.find("note").unwrap().bounds();
    ui.point_at(Point::new(link.x + link.width * 0.98, link.center().y));
    ui.simulate([press.clone(), release.clone(), copy.clone()]);

    let alpha = ui.find("alpha").unwrap().bounds();
    let gamma = ui.find("gamma").unwrap().bounds();
    ui.point_at(Point::new(alpha.x + alpha.width * 0.05, alpha.center().y));
    ui.simulate([press]);
    ui.point_at(gamma.center());
    ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position: gamma.center() })]);
    ui.point_at(Point::new(gamma.x + gamma.width, gamma.center().y));
    ui.simulate([release, copy]);

    let mut messages = ui.into_messages();
    for label in ["prose link", "table link"] {
        let Some(Message::Link(uri)) = messages.next() else { panic!("{label} did not open") };
        let (file, in_session) = crate::chat::transcript::file_link(&uri, Some(folder.path())).unwrap().unwrap();
        assert_eq!(file.path, omgui_util::fs::canonicalize(&note).unwrap(), "{label}");
        assert!(in_session);
    }
    assert_eq!(messages.next(), Some(Message::Copy("alpha\n\nbeta\n\ngamma".into())));
    assert_eq!(messages.next(), None);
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
