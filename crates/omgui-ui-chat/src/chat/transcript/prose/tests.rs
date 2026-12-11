use super::*;
use iced::{Event, Point, Rectangle, Size, Theme, keyboard, mouse};

type Simulator<'a> = iced_test::Simulator<'a, Message>;

fn drag(ui: &mut Simulator<'_>, start: Point, end: Point) {
    ui.point_at(start);
    ui.simulate([Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
    ui.point_at(end);
    ui.simulate([
        Event::Mouse(mouse::Event::CursorMoved { position: end }),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
}

fn press_copy(ui: &mut Simulator<'_>) {
    ui.simulate([Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("c".into()), modified_key: keyboard::Key::Character("c".into()),
        physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
        location: keyboard::Location::Standard, modifiers: keyboard::Modifiers::COMMAND, repeat: false, text: None,
    })]);
}

fn clipboard_writes(ui: Simulator<'_>) -> Vec<String> {
    use iced::advanced::clipboard::Kind;
    use iced_runtime::{Action, clipboard, task};

    let mut state = crate::chat::transcript::State::default();
    ui.into_messages().flat_map(|message| {
        task::into_stream(state.update(message)).into_iter().flat_map(|actions| {
            futures::executor::block_on_stream(actions).filter_map(|action| match action {
                Action::Clipboard(clipboard::Action::Write { target: Kind::Standard, contents }) => Some(contents),
                _ => None,
            })
        })
    }).collect()
}

fn text_bounds(ui: &mut Simulator<'_>, needle: &str) -> Rectangle {
    ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
        iced_test::selector::Candidate::Text { bounds, content, .. } if content.trim() == needle => Some(bounds),
        _ => None,
    }).unwrap()
}

fn edge(bounds: Rectangle, right: bool) -> Point {
    Point::new(if right { bounds.x + bounds.width - 0.25 } else { bounds.x + 0.25 }, bounds.center_y())
}

#[test]
fn inline_math_drag_copies_tex_with_paragraph_breaks() {
    use omgui_ui_kit::theme::{Variant, builtin_tokens, set_active};

    let previous = tokens();
    let source = "ALPHA\n\nbefore $x+1$ after\n\nBETA";
    let streamed = Streamed::new(source);
    let dir = tempfile::tempdir().unwrap();
    let captures = std::env::var_os("OMGUI_INLINE_MATH_CAPTURE_DIR").map(std::path::PathBuf::from);
    for (variant, theme, name) in [(Variant::Light, Theme::Light, "light"), (Variant::Dark, Theme::Dark, "dark")] {
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        let look = Look::new(&tokens);
        let render = || Simulator::with_size(iced::Settings::default(), Size::new(360.0, 180.0), view(&streamed, source, look, None));
        for (case, expected) in [
            ("equation", "$x+1$"),
            ("from-after", "$x+1$ after"),
            ("sentence", "before $x+1$ after"),
            ("paragraphs", source),
        ] {
            let mut ui = render();
            let math = text_bounds(&mut ui, "$x+1$");
            let before = text_bounds(&mut ui, "before");
            let after = text_bounds(&mut ui, "after");
            let (start, end) = match case {
                "equation" => (edge(math, false), edge(math, true)),
                "from-after" => (edge(after, true), edge(math, false)),
                "sentence" => (edge(before, false), edge(after, true)),
                _ => (edge(text_bounds(&mut ui, "ALPHA"), false), edge(text_bounds(&mut ui, "BETA"), true)),
            };
            let unselected = dir.path().join(name);
            if case == "equation" {
                let frame = ui.snapshot(&theme).unwrap();
                frame.matches_image(&unselected).unwrap();
                if let Some(dir) = &captures {
                    frame.matches_image(dir.join(format!("{name}-unselected"))).unwrap();
                }
            }
            drag(&mut ui, start, end);
            if case == "equation" || captures.is_some() {
                let selected = ui.snapshot(&theme).unwrap();
                if case == "equation" {
                    assert!(!selected.matches_image(&unselected).unwrap(), "{name}: dragging across only the equation must visibly highlight it");
                }
                if let Some(dir) = &captures {
                    selected.matches_image(dir.join(format!("{name}-{case}"))).unwrap();
                }
            }
            press_copy(&mut ui);
            assert_eq!(clipboard_writes(ui), [expected], "{name}: {case}");
        }
    }
    set_active((*previous).clone());
}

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
            let start = Point::new(bounds.x + 1.0, y);
            let end = if target == "last line" { Point::new(bounds.x + 20.0, y) } else { Point::new(bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0) };
            drag(&mut ui, start, end);
            press_copy(&mut ui);
            ui.click("Copy code block").unwrap();
            let copied: Vec<_> = ui.into_messages().filter_map(|message| if let Message::Copy(text) = message { Some(text) } else { None }).collect();
            let expected = match target { "gutter" => vec![raw], "last line" => vec!["}", raw], _ => vec![raw.strip_suffix('\n').unwrap(), raw] };
            assert_eq!(copied, expected, "language={language:?}, target={target}, source={source:?}");
        }
    }
}
