use super::*;
use futures::StreamExt;
use omgui_surfaces::docs::{AnimationStep, PageSize, TextBox};
use omgui_util::error::Result as DocResult;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const PAGE: PageSize = PageSize { width: 100.0, height: 75.0 };

/// A deck whose slide 1 is hidden, slide 3 mentions a giraffe and slide 0 links to slide 3; `reads` counts the page metadata asked for.
#[derive(Default)]
struct Fake { pages: usize, big: bool, renders: AtomicUsize, reads: AtomicUsize, frames: Mutex<Vec<(usize, usize, u32)>>, animations: HashMap<usize, PageAnimation> }

fn body(page: usize) -> &'static str { if page == 3 { "the Giraffe stands tall" } else { "plain words" } }

impl Fake {
    fn size(&self) -> PageSize { if self.big { PageSize { width: 2000.0, height: 1500.0 } } else { PAGE } }
    fn read(&self) { self.reads.fetch_add(1, Ordering::SeqCst); }
}

impl Paged for Fake {
    fn page_count(&self) -> usize { self.pages }
    fn page_size(&self, _: usize) -> DocResult<PageSize> {
        self.read();
        Ok(self.size())
    }
    fn render(&self, index: usize, scale: f32, _: &Fonts, _: &RenderOpts) -> DocResult<Rgba> {
        self.renders.fetch_add(1, Ordering::SeqCst);
        let (w, h) = self.size().pixels(scale);
        Ok(Rgba::filled(w, h, [index as u8, 0, 0, 255]))
    }
    fn render_frame(&self, index: usize, scale: f32, _: &Fonts, _: &RenderOpts, step: usize, elapsed_ms: u32) -> DocResult<Rgba> {
        self.frames.lock().unwrap().push((index, step, elapsed_ms));
        let (w, h) = self.size().pixels(scale);
        Ok(Rgba::filled(w, h, [index as u8, step as u8 * 50, 0, 255]))
    }
    fn query(&self, query: &DataQuery) -> Option<DocResult<Value>> {
        let DataQuery::Text { page: Some(page) } = query else { return None };
        // Shape names aren't page text: slide 5's shape is named after the giraffe, its text isn't.
        Some(Ok(serde_json::json!({ "title": format!("Slide {page}"), "body": [body(*page)], "shapes": [{ "name": "giraffe" }] })))
    }
    fn text_boxes(&self, index: usize) -> Vec<TextBox> {
        vec![
            TextBox { x: 10.0, y: 10.0, width: 80.0, height: 12.0, text: format!("Slide {index}") },
            TextBox { x: 10.0, y: 30.0, width: 60.0, height: 12.0, text: body(index).into() },
        ]
    }
    fn animation(&self, index: usize) -> Option<PageAnimation> {
        self.read();
        self.animations.get(&index).cloned()
    }
    fn links(&self, index: usize) -> Vec<PageLink> {
        self.read();
        if index == 0 { vec![PageLink { x: 0.0, y: 0.0, width: 50.0, height: 20.0, target: LinkTarget::Page(3) }] } else { Vec::new() }
    }
    fn notes(&self, index: usize) -> Option<String> {
        self.read();
        (index == 0).then(|| "Say hello".into())
    }
    fn hidden(&self, index: usize) -> bool {
        self.read();
        index == 1
    }
    fn notices(&self, index: usize) -> Vec<String> {
        self.read();
        if index == 2 { vec!["3D model (shown as its fallback)".into()] } else { Vec::new() }
    }
}

fn runtime() -> tokio::runtime::Runtime { tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap() }

fn deck_at(fake: &Arc<Fake>, factor: f32) -> Deck {
    let opened = Opened::read(Arc::clone(fake) as Arc<dyn Paged>, Format::Pptx).unwrap();
    Deck::new(opened, Fonts::none(), Size::new(800.0, 600.0), factor)
}

fn deck(fake: &Arc<Fake>) -> Deck { deck_at(fake, 1.0) }

/// Runs `task` and everything it leads to, feeding the results back to the deck.
fn settle(rt: &tokio::runtime::Runtime, deck: &mut Deck, task: Task<Message>) {
    let mut pending = vec![task];
    while let Some(task) = pending.pop() {
        let Some(stream) = iced_runtime::task::into_stream(task) else { continue };
        let outputs = rt.block_on(async {
            let outputs = stream.filter_map(|action| async move { if let iced_runtime::Action::Output(message) = action { Some(message) } else { None } });
            tokio::time::timeout(Duration::from_secs(10), outputs.collect::<Vec<_>>()).await.expect("the deck settles")
        });
        pending.extend(outputs.into_iter().map(|message| deck.update(message)));
    }
}

fn send(rt: &tokio::runtime::Runtime, deck: &mut Deck, message: Message) {
    let task = deck.update(message);
    settle(rt, deck, task);
}

#[test]
fn renders_run_as_tasks_into_a_bounded_cache() {
    let rt = runtime();
    let fake = Arc::new(Fake { pages: 50, ..Fake::default() });
    let mut deck = deck(&fake);
    let task = deck.refresh();
    drop(deck.view(false));
    assert_eq!(fake.renders.load(Ordering::SeqCst), 0, "neither refresh nor view renders on the UI thread");
    let asked = deck.pending.len();
    assert!((1..20).contains(&asked), "only pages and thumbnails in view are asked for: {asked}");
    assert!(deck.refresh().units() == 0, "pending renders aren't asked for twice");
    settle(&rt, &mut deck, task);
    assert_eq!(fake.renders.load(Ordering::SeqCst), asked);
    assert!(deck.cache.get((0, 100)).is_some() && deck.cache.get((0, quantize(thumb_scale(Size::new(100.0, 75.0))))).is_some(), "the page and its thumbnail");
    assert!(deck.cache.get((40, 100)).is_none());

    let top = deck.page_top(40);
    let task = deck.update(Message::Scrolled { top, viewport: Size::new(800.0, 600.0) });
    assert_eq!((deck.page(), fake.renders.load(Ordering::SeqCst)), (40, asked));
    settle(&rt, &mut deck, task);
    assert!(deck.cache.get((40, 100)).is_some());

    // A budget smaller than what the views show: everything else goes, what they show stays.
    let one = deck.cache.get((40, 100)).unwrap().pixels.len();
    deck.cache = Cache::new(one);
    send(&rt, &mut deck, Message::Layout(Layout::Single));
    send(&rt, &mut deck, Message::Zoom(ZoomChange::Actual));
    assert!(deck.wanted.contains(&(40, 100)) && deck.wanted.iter().all(|key| deck.cache.get(*key).is_some()), "renders in view are never evicted");
    assert!(deck.cache.entries.keys().all(|key| deck.wanted.contains(key)), "the rest is evicted past the budget");
}

#[test]
fn renders_follow_the_window_scale_and_stay_capped() {
    let rt = runtime();
    let fake = Arc::new(Fake { pages: 4, ..Fake::default() });
    let mut deck = deck_at(&fake, 2.0);
    let task = deck.refresh();
    let thumb = quantize(thumb_scale(Size::new(100.0, 75.0)) * 2.0);
    assert!(deck.pending.contains(&(0, 200)) && deck.pending.contains(&(0, thumb)), "pages and thumbnails render at twice the size on a 2x window: {:?}", deck.pending);
    settle(&rt, &mut deck, task);
    assert_eq!(deck.picture(0, 1.0).map(|p| (p.width, p.height)), Some((200, 150)), "drawn in a 100x75 logical rect");
    send(&rt, &mut deck, Message::Zoom(ZoomChange::Actual));
    let task = deck.rescale(1.0);
    assert!(deck.pending.contains(&(0, 100)), "moving to a 1x window renders anew");
    settle(&rt, &mut deck, task);

    // A 2000x1500 point page at 800% would be 192 megapixels: it renders at most 16 and stretches.
    let fake = Arc::new(Fake { pages: 3, big: true, ..Fake::default() });
    let mut deck = deck_at(&fake, 1.0);
    send(&rt, &mut deck, Message::Layout(Layout::Single));
    for _ in 0..20 { send(&rt, &mut deck, Message::Zoom(ZoomChange::In)) }
    assert_eq!(deck.scale(), ZOOM.1);
    let shown = deck.picture(0, deck.scale()).expect("the zoomed page renders");
    assert!(shown.width > 4000 && (shown.width * shown.height) as f32 <= MAX_PIXELS * 1.01, "{}x{}", shown.width, shown.height);
}

#[test]
fn the_keyboard_follows_focus_and_yields_to_overlays() {
    let rt = runtime();
    let fake = Arc::new(Fake { pages: 4, ..Fake::default() });
    let mut deck = deck(&fake);
    let keys = |deck: &Deck, blocked: bool| -> usize {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 600.0), deck.view(blocked));
        ui.tap_key(Named::PageDown);
        ui.into_messages().filter(|m| matches!(m, Message::Key(_))).count()
    };
    assert_eq!(keys(&deck, false), 0, "an unfocused deck leaves keys alone");
    send(&rt, &mut deck, Message::Go(0));
    assert_eq!((keys(&deck, false), keys(&deck, true)), (1, 0), "focused, it takes them unless the palette or an overlay is open");
    send(&rt, &mut deck, Message::Play);
    assert_eq!(keys(&deck, false), 1);
    send(&rt, &mut deck, Message::Focus(false));
    assert_eq!(keys(&deck, false), 0, "a show whose deck lost focus leaves keys to the rest of the app");
    assert_eq!(keys(&deck, true), 0);
    send(&rt, &mut deck, Message::Advance);
    assert_eq!(keys(&deck, false), 1, "a click on the show takes the keyboard back");
}

#[test]
fn keys_links_and_search_navigate() {
    let rt = runtime();
    let fake = Arc::new(Fake { pages: 50, ..Fake::default() });
    let mut deck = deck(&fake);
    let key = |deck: &mut Deck, key: Key| send(&rt, deck, Message::Key(key));
    for (keys, page) in [
        (vec![Key::End], 49),
        (vec![Key::Home], 0),
        (vec![Key::Digit(1), Key::Digit(2), Key::Enter], 11),
        (vec![Key::PageDown, Key::Right], 13),
        (vec![Key::Left, Key::PageUp], 11),
        (vec![Key::Digit(9), Key::Digit(9), Key::Enter], 49),
        (vec![Key::Digit(3), Key::Backspace, Key::Digit(2), Key::Enter], 1),
    ] {
        keys.iter().for_each(|k| key(&mut deck, *k));
        assert_eq!(deck.page(), page, "{keys:?}");
    }

    assert_eq!(deck.rail_entries()[..3], [(0, false), (1, true), (2, false)], "the rail lists every slide, the hidden one marked");
    assert_eq!((deck.pages[0].notes.as_deref(), &deck.pages[2].notices[..]), (Some("Say hello"), &["3D model (shown as its fallback)".to_owned()][..]));
    let link = link_at(&deck.pages[0].links, Point::new(20.0, 10.0)).expect("a link under the point").target.clone();
    assert!(link_at(&deck.pages[0].links, Point::new(60.0, 10.0)).is_none());
    send(&rt, &mut deck, Message::Link(link));
    assert_eq!(deck.page(), 3, "a link to a slide jumps there");

    send(&rt, &mut deck, Message::Go(0));
    send(&rt, &mut deck, Message::Search("giraffe".into()));
    let line = Rectangle::new(Point::new(10.0, 30.0), Size::new(60.0, 12.0));
    assert_eq!(deck.search.hits, [Hit { page: 3, rect: Some(line) }], "the word on slide 3, its line highlighted; shape names don't match");
    assert_eq!((deck.page(), deck.search.at), (3, Some(0)));
    send(&rt, &mut deck, Message::Search("plain".into()));
    assert_eq!(deck.search.hits.len(), 49);
    assert_eq!(deck.page(), 4, "the first match from the current page");
    send(&rt, &mut deck, Message::Hit(true));
    assert_eq!(deck.page(), 5);
    send(&rt, &mut deck, Message::Go(0));
    send(&rt, &mut deck, Message::Search("plain".into()));
    send(&rt, &mut deck, Message::Hit(false));
    assert_eq!(deck.page(), 49, "previous wraps around");
    send(&rt, &mut deck, Message::Key(Key::Escape));
    assert!(deck.search.hits.is_empty() && deck.search.query.is_empty(), "Escape clears the search");
}

#[test]
fn the_show_steps_through_builds_and_transitions() {
    let rt = runtime();
    let step = |duration_ms, auto, summary: &[&str]| AnimationStep { duration_ms, auto, summary: summary.iter().map(|s| s.to_string()).collect() };
    let animations = HashMap::from([
        (0, PageAnimation { steps: vec![step(40, true, &["Fade in Title"]), step(40, false, &["Spin Logo (not animated)", "Fly in Body"]), step(0, true, &["Appear Footer"])], transition: None }),
        (2, PageAnimation { steps: Vec::new(), transition: Some(Transition { kind: TransitionKind::Fade, duration_ms: 60, direction: (0.0, 0.0) }) }),
    ]);
    let fake = Arc::new(Fake { pages: 4, animations, ..Fake::default() });
    let opened = Opened::read(Arc::clone(&fake) as Arc<dyn Paged>, Format::Pptx).unwrap();
    let reads = fake.reads.load(Ordering::SeqCst);
    assert!(reads >= 4 * 6, "opening reads every page's size, notes, notices, links, visibility and builds: {reads}");
    let mut deck = Deck::new(opened, Fonts::none(), Size::new(800.0, 600.0), 1.0);

    send(&rt, &mut deck, Message::Play);
    let show = deck.show.as_ref().expect("the show runs");
    assert_eq!((show.slide, show.step, show.run.is_none()), (0, 1, true), "the auto step ran; the click step waits");
    let frames = fake.frames.lock().unwrap().clone();
    assert!(frames.iter().any(|&(slide, step, elapsed)| (slide, step) == (0, 0) && elapsed > 0), "frames part-way through the auto step: {frames:?}");
    assert_eq!(frames.last(), Some(&(0, 1, 0)), "then the finished step");
    assert!(deck.unanimated().is_empty());

    let task = deck.update(Message::Advance);
    assert_eq!(deck.unanimated(), ["Spin Logo"], "the marker lists the step's effects that aren't animated");
    settle(&rt, &mut deck, task);
    assert_eq!(deck.show.as_ref().map(|s| (s.slide, s.step)), Some((0, 3)), "the click step and the auto step after it ran");

    let stale = deck.show.as_ref().unwrap().generation - 1;
    let _ = deck.update(Message::Frame { generation: stale, elapsed: 0, picture: Err("stale".into()) });
    assert!(deck.error.is_none(), "an older frame is dropped");

    fake.frames.lock().unwrap().clear();
    let task = deck.update(Message::Key(Key::Space));
    let show = deck.show.as_ref().unwrap();
    assert_eq!(show.slide, 2, "the hidden slide is skipped");
    assert!(show.run.as_ref().is_some_and(|run| run.transition.is_some()), "the fade into slide 2 runs");
    settle(&rt, &mut deck, task);
    let show = deck.show.as_ref().unwrap();
    assert!(show.run.is_none());
    assert_eq!(show.picture.as_ref().map(|p| p.pixels[..4].to_vec()), Some(vec![2, 0, 0, 255]), "the transition ends on slide 2");
    assert!(fake.frames.lock().unwrap().len() >= 2, "the transition rendered several frames");

    send(&rt, &mut deck, Message::Back);
    assert_eq!(deck.show.as_ref().map(|s| (s.slide, s.step)), Some((0, 3)), "back returns to slide 0 with its builds done");
    send(&rt, &mut deck, Message::Back);
    assert_eq!(deck.show.as_ref().map(|s| s.step), Some(2), "and then steps back");
    send(&rt, &mut deck, Message::Key(Key::Escape));
    assert!(!deck.presenting());
    assert_eq!(deck.page(), 0);
    assert_eq!(fake.reads.load(Ordering::SeqCst), reads, "the deck and its show read nothing more from the document on the UI thread");
}
