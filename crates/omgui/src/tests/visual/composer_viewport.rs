use super::{App, Base, Cache, Event, Message, Renderer, Size, TestApp, UserInterface, Variant, builtin_tokens, chat, clipboard, mouse, renderer, set_active, tiny_skia, window};
use futures::StreamExt as _;
use iced::keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}};
use iced::widget::text_editor::{Action, Edit};
use iced::{Color, Rectangle};
use iced_graphics::{Viewport, damage, text::Text};
use iced_tiny_skia::Layer;
use std::fmt::Write as _;
use std::sync::Arc;
use tiny_skia::{Mask, Pixmap};

struct RetainedSurface {
    viewport: Viewport,
    previous: Vec<Layer>,
    presented: Pixmap,
    full_redraw: Pixmap,
    mask: Mask,
}

impl RetainedSurface {
    fn new(size: Size<u32>) -> Self {
        let Size { width, height } = size;
        Self {
            viewport: Viewport::with_physical_size(size, 1.0),
            previous: Vec::new(),
            presented: Pixmap::new(width, height).unwrap(),
            full_redraw: Pixmap::new(width, height).unwrap(),
            mask: Mask::new(width, height).unwrap(),
        }
    }

    fn present(&mut self, renderer: &mut Renderer, background: Color) -> Rectangle {
        let Renderer::Secondary(renderer) = renderer else { panic!("expected TinySkia") };
        let full = Rectangle::with_size(self.viewport.logical_size());
        // Replay TinySkia's compositor with a buffer of age one. Headless::screenshot alone
        // always starts clean, and therefore cannot reveal pixels left by an earlier frame.
        let layers = renderer.layers();
        let text_box = layers.iter().flat_map(|layer| &layer.text).find_map(|item| {
            item.as_slice().iter().find_map(|text| match text {
                Text::Editor { clip_bounds, transformation, .. } => Some(*clip_bounds * *transformation * item.transformation()),
                _ => None,
            })
        }).expect("the composer drew an editor");
        let damage = if self.previous.is_empty() { vec![full] } else {
            damage::diff(&self.previous, layers, |layer| vec![layer.bounds], Layer::damage)
        };
        if !damage.is_empty() {
            self.previous.clear();
            self.previous.extend_from_slice(layers);
            renderer.draw(&mut self.presented.as_mut(), &mut self.mask, &self.viewport, &damage::group(damage, full), background);
        }
        renderer.draw(&mut self.full_redraw.as_mut(), &mut self.mask, &self.viewport, &[full], background);
        text_box
    }
}

fn build<'a>(app: &'a App, renderer: &mut Renderer, size: Size, cache: Cache) -> UserInterface<'a, Message, iced::Theme, Renderer> {
    UserInterface::build(chat::view_composer(app, None), size, cache, renderer)
}

fn draft(dense_at_top: bool) -> Arc<String> {
    let dense = "gW".repeat(48) + "g";
    let sparse = " ".repeat(96) + ".";
    let mut text = String::with_capacity(206_000);
    for line in 1..=2_000 {
        let marker = if (line <= 1_000) == dense_at_top { &dense } else { &sparse };
        writeln!(text, "{line:04} {marker}").unwrap();
    }
    assert_eq!(text.len(), 206_000);
    Arc::new(text)
}

#[test]
fn composer_long_paste_home_end_erases_the_previous_viewport() {
    let mut renderer = tiny_skia();
    let mut surface = RetainedSurface::new(Size::new(1280, 540));
    let size = surface.viewport.logical_size();
    let tokens = builtin_tokens(Variant::Light);
    let theme = tokens.theme();
    let base = theme.base();
    let cursor = mouse::Cursor::Unavailable;

    for dense_at_top in [false, true] {
        // A fresh composer/buffer each time, with different ink at the two ends of the draft.
        let mut test = TestApp::test("fake");
        set_active((*tokens).clone());
        test.send(Message::from(chat::Msg::Composer(None, chat::composer::Message::Edit(Action::Edit(Edit::Paste(draft(dense_at_top)))))));
        let mut cache = Cache::new();
        for (jump, dense) in [(None, !dense_at_top), (Some(Named::Home), dense_at_top), (Some(Named::End), !dense_at_top)] {
            let mut ui = build(&test.app, &mut renderer, size, cache);
            let mut messages = Vec::new();
            if let Some(jump) = jump {
                let key = Key::Named(jump);
                let event = Event::Keyboard(keyboard::Event::KeyPressed {
                    modified_key: key.clone(), key, modifiers: Modifiers::CTRL, repeat: false, text: None,
                    physical_key: Physical::Unidentified(NativeCode::Unidentified), location: keyboard::Location::Standard,
                });
                let (_, statuses) = ui.update(&[event], cursor, &mut renderer, &mut clipboard::Null, &mut messages);
                assert_eq!(statuses, [iced::event::Status::Captured]);
                cache = ui.into_cache();
                for message in messages.drain(..) { test.send(message); }
                ui = build(&test.app, &mut renderer, size, cache);
            } else {
                let focus = chat::focus_editor(&test.app, None).expect("the draft has an editor");
                let mut actions = iced_runtime::task::into_stream(focus).unwrap();
                let Some(iced_runtime::Action::Widget(mut focus)) = futures::executor::block_on(actions.next()) else {
                    panic!("expected a composer focus operation")
                };
                ui.operate(&renderer, focus.as_mut());
            }
            // Suppress the time-dependent caret without changing the widget's keyboard focus.
            ui.update(&[Event::Window(window::Event::Unfocused)], cursor, &mut renderer, &mut clipboard::Null, &mut messages);
            ui.draw(&mut renderer, &theme, &renderer::Style { text_color: base.text_color }, cursor);
            cache = ui.into_cache();
            let text_box = surface.present(&mut renderer, base.background_color);

            let x = text_box.x.floor() as u32;
            let right = (text_box.x + text_box.width).ceil() as u32;
            let y = text_box.y.floor() as u32;
            let bottom = (text_box.y + text_box.height).ceil() as u32;
            // Ignore the numbered prefixes here: the marker stripe switches between visible
            // ink and whitespace, so the comparison cannot pass with an empty or static view.
            let columns = x + 96..x + 272;
            let ink = (y + 12..bottom - 12).any(|row| {
                let blank = surface.presented.pixel(x + 1150, row);
                columns.clone().any(|column| surface.presented.pixel(column, row) != blank)
            });
            assert_eq!(ink, dense, "wrong viewport after {jump:?} (dense at top: {dense_at_top})");
            let stale = (y..bottom).find_map(|row| {
                (x..right).find(|&column| surface.presented.pixel(column, row) != surface.full_redraw.pixel(column, row))
                    .map(|column| (column, row))
            });
            assert_eq!(stale, None, "retained composer pixels differ from a clean redraw after {jump:?} (dense at top: {dense_at_top})");
            if jump.is_some() {
                // The same glyph may overdraw in both captures. Check the chrome separately
                // against a same-row blank column above and below the text clip.
                let stray = (y - 6..y).chain(bottom..bottom + 6).find_map(|row| {
                    let blank = surface.full_redraw.pixel(x + 1150, row);
                    columns.clone().find(|&column| surface.presented.pixel(column, row) != blank || surface.full_redraw.pixel(column, row) != blank)
                        .map(|column| (column, row))
                });
                assert_eq!(stray, None, "text outside the composer viewport after {jump:?} (dense at top: {dense_at_top})");
            }
        }
    }
}
