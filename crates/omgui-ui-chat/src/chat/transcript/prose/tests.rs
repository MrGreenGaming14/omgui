use super::*;
use iced::{Event, Point, Size, keyboard, mouse};

#[test]
fn prose_in_table_cells_wraps_inside_the_transcript_width() {
    let source = "| Area | Issues |\n|---|---|\n| Docker | Read the report for the full context and check whether the scrolling behavior hides the rest of this description. |\n| Desktop | [Short description.](https://example.com) |\n";
    let streamed = Streamed::new(source);
    let target = Cell::default();
    let bounds = |width| {
        let look = Look::new(&tokens());
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(width, 400.0), view(&streamed, source, look, None, &target));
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
    let target = Cell::default();
    for (language, source, raw) in [
        ("rust", format!("```rust\n{raw}"), raw),
        ("rust", format!("```rust\n{raw}```"), raw),
        ("unknown", format!("```unknown\n{raw}```"), raw),
        ("", format!("```\n{raw}```"), raw),
        ("go", "- x\n  ```go\n  func main() {\n\té()\n  }\n  ```".into(), "func main() {\n  é()\n}\n"),
    ] {
        let mut streamed = Streamed::default();
        for (index, ch) in source.char_indices() { streamed.push(&source[index..index + ch.len_utf8()]); }
        for selection in ["gutter", "code", "last line"] {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 480.0), view(&streamed, &source, look, None, &target));
            ui.find(if language.is_empty() { "text" } else { language }).unwrap();
            let bounds = ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Text { bounds, content, .. }
                    if content.starts_with(if selection == "gutter" { "1\n2\n3" } else { "f" }) => Some(bounds),
                _ => None,
            }).unwrap();
            let y = if selection == "last line" { bounds.y + bounds.height - 1.0 } else { bounds.y + 1.0 };
            ui.point_at(Point::new(bounds.x + 1.0, y));
            ui.simulate([Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
            let end = if selection == "last line" { Point::new(bounds.x + 20.0, y) } else { Point::new(bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0) };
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
            let expected = match selection { "gutter" => vec![raw], "last line" => vec!["}", raw], _ => vec![raw.strip_suffix('\n').unwrap(), raw] };
            assert_eq!(copied, expected, "language={language:?}, selection={selection}, source={source:?}");
        }
    }
}

#[test]
fn late_footnote_definition_resolves_across_split_stream_chunks() {
    use iced_test::selector::{Candidate, Target};

    let mut source = "An earlier paragraph.\n\n[".to_owned();
    let mut streamed = Streamed::new(&source);
    let target = Cell::default();
    let look = Look::new(&tokens());
    for chunk in ["^shared]\n\n", "A later paragraph.\n\n["] {
        source.push_str(chunk);
        streamed.append(&source, chunk);
    }
    {
        let mut ui = iced_test::simulator(view(&streamed, &source, look, None, &target));
        assert!(ui.find("Footnotes").is_err());
    }
    for chunk in ["^shared]", ": A **late note**."] {
        source.push_str(chunk);
        streamed.append(&source, chunk);
    }
    let mut ui = iced_test::simulator(view(&streamed, &source, look, None, &target));
    let reference = ui.click(|candidate: Candidate<'_>| match candidate {
        Candidate::Text { content, .. } if matches!(content, "[1]" | "[" | "[1" | "1" | "1]" | "]") =>
            Some(Target::from(candidate)),
        _ => None,
    }).unwrap().bounds();
    let note = ui.find("late note").unwrap().bounds();
    assert!(reference.y < note.y);
    assert!(target.take().is_some(), "clicking the reference from an earlier chunk reaches a note");
}

#[test]
fn footnote_reference_links_use_the_reply_wide_definitions() {
    for (source, url) in [
        ("Read[^n].\n\n[^n]: See [the manual][manual].\n\n[manual]: https://example.com/manual",
         "https://example.com/manual"),
        (concat!(
            "Read[^n].\n\n",
            "[^other]: Definitions.\n\n",
            "    [straße]: <https://example.com/a(b)?q=x&amp;amp;y> \"Reference title\"\n\n",
            "[^n]: See [the manual][STRASSE].\n\n",
            "    ```text\n    Open code fence\n\n",
            "[STRASSE]: https://wrong.example/",
        ), "https://example.com/a(b)?q=x&amp;y"),
    ] {
        let streamed = Streamed::new(source);
        let target = Cell::default();
        let mut ui = iced_test::simulator(view(&streamed, source, Look::new(&tokens()), None, &target));
        ui.click("the manual").unwrap();
        assert_eq!(ui.into_messages().collect::<Vec<_>>(), [Message::Link(url.into())]);
    }
}

#[test]
fn unicode_equivalent_footnote_references_open_the_same_note() {
    use iced_test::selector::{Candidate, Target};

    let source = "First\n\n[^STRASSE]\n\nSecond\n\n[^straße]\n\n[^straße]: A note.\n\n[^STRASSE]: Duplicate note.";
    let streamed = Streamed::new(source);
    let target = Cell::default();
    let mut ui = iced_test::simulator(view(&streamed, source, Look::new(&tokens()), None, &target));
    let first = ui.find("First").unwrap().bounds().y;
    let second = ui.find("Second").unwrap().bounds().y;
    let note = ui.find("A note.").unwrap().bounds().y;
    let click = |ui: &mut iced_test::Simulator<_>, top, bottom| {
        ui.click(move |candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. }
                if bounds.y > top && bounds.y < bottom
                    && matches!(content, "[1]" | "[" | "[1" | "1" | "1]" | "]") =>
                Some(Target::from(candidate)),
            _ => None,
        }).unwrap();
        target.take().expect("the numbered link opens a note")
    };
    assert_eq!(click(&mut ui, first, second), click(&mut ui, second, note));
    assert!(ui.find("Duplicate note.").is_err());
}

#[test]
fn footnote_code_copy_uses_the_exact_dedented_note_source() {
    use iced_test::selector::{Candidate, Target};
    let source = "[^note]\n\n```text\nbody code\n```\n\n[^note]: See [the manual](https://example.com).\n\n    ```text\n    café [^literal]  \n    \n      indented\n    ```";
    let streamed = Streamed::new(source);
    let target = Cell::default();
    let mut ui = iced_test::simulator(view(&streamed, source, Look::new(&tokens()), None, &target));
    let note = ui.click("the manual").unwrap().bounds();
    ui.click(move |candidate: Candidate<'_>| match candidate {
        Candidate::Text { bounds, content: "Copy code block", .. } if bounds.y > note.y => Some(Target::from(candidate)),
        _ => None,
    }).unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [
        Message::Link("https://example.com".into()),
        Message::Copy("café [^literal]  \n\n  indented\n".into()),
    ]);
}
