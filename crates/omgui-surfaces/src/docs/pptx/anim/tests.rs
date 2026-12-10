use super::*;
use crate::docs::Paged;
use crate::docs::pptx::PptxDoc;
use crate::docs::pptx::theme::{ClrMap, Colors, Theme};
use crate::docs::pptx::{timing, xml};

fn fixture() -> PptxDoc {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pptx/animations.pptx");
    PptxDoc::parse(&std::fs::read(path).unwrap()).unwrap()
}

fn node(src: &str) -> xml::Node {
    let n = xml::parse(src).unwrap();
    if n.name.is_empty() { n.children.into_iter().next().unwrap() } else { n }
}

/// Slide 1 of the fixture with its timing replaced by `click_pars` inside a main sequence.
fn with_timing(doc: &PptxDoc, click_pars: &str) -> SlideModel {
    let src = format!(
        r#"<p:timing xmlns:p="p"><p:tnLst><p:par><p:cTn id="1" dur="indefinite" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{click_pars}</p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
    );
    let (theme, map) = (Theme::default(), ClrMap::default());
    let mut slide = doc.model().slides[0].clone();
    slide.timing = Some(timing::parse_timing(&node(&src), Colors { theme: &theme, map: &map, placeholder: None }));
    slide
}

fn click(delay: &str, inner: &str) -> String {
    format!(r#"<p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst><p:childTnLst>{inner}</p:childTnLst></p:cTn></p:par>"#)
}

fn effect(class: &str, preset: u32, node_type: &str, delay: u32, behaviors: &str) -> String {
    format!(
        r#"<p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst><p:childTnLst><p:par><p:cTn presetID="{preset}" presetClass="{class}" nodeType="{node_type}" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{behaviors}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#
    )
}

fn bhvr(spid: u32, dur: u32, delay: u32, attrs: &str) -> String {
    let attrs = if attrs.is_empty() { String::new() } else { format!("<p:attrNameLst>{}</p:attrNameLst>", attrs.split(',').map(|a| format!("<p:attrName>{a}</p:attrName>")).collect::<String>()) };
    format!(r#"<p:cBhvr><p:cTn dur="{dur}" fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl>{attrs}</p:cBhvr>"#)
}

fn show(spid: u32, val: &str, delay: u32) -> String {
    format!(r#"<p:set>{}<p:to><p:strVal val="{val}"/></p:to></p:set>"#, bhvr(spid, 1, delay, "style.visibility"))
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02 * b.abs().max(1.0)
}

#[test]
fn steps_states_and_transitions_follow_the_timing_tree() {
    let doc = fixture();
    let pres = doc.model();

    // Fixture slide 1: fade (click) + fly (with) + zoom (after, 750 ms delay) in one click step.
    let a = doc.animation(0).unwrap();
    assert_eq!(a.steps.len(), 1);
    assert!(!a.steps[0].auto);
    assert_eq!(a.steps[0].duration_ms, 1250);
    assert_eq!(a.steps[0].summary, ["Fade in Rounded Rectangle 2", "Fly in Rounded Rectangle 3", "Zoom in Rounded Rectangle 4"]);
    assert_eq!(a.transition, Some(Transition { kind: TransitionKind::Fade, duration_ms: 750, direction: (0.0, 0.0) }));
    let anim = SlideAnimation::new(pres, &pres.slides[0]);
    let before = anim.frame(0, 0);
    assert!(!before.shape(3).visible && !before.shape(4).visible && !before.shape(5).visible);
    assert!(before.shape(2).visible, "unanimated title stays visible");
    let half = anim.frame(0, 250);
    assert!(near(half.shape(3).opacity, 0.5), "{:?}", half.shape(3));
    let (early, late) = (anim.frame(0, 100).shape(4).offset.0, anim.frame(0, 400).shape(4).offset.0);
    assert!(early < late && late < 0.0, "fly in from the left: {early} → {late}");
    assert!(!anim.frame(0, 700).shape(5).visible, "the after-effect waits for its delay");
    assert!(anim.frame(0, 1000).shape(5).scale.0 < 1.0);
    let done = anim.frame(1, 0);
    for id in [3, 4, 5] {
        assert_eq!(done.shape(id), ShapeState::default(), "shape {id}");
    }

    // Slide 2: exit fade, spin, motion path; push up.
    let a = doc.animation(1).unwrap();
    assert_eq!(a.steps.iter().map(|s| s.duration_ms).collect::<Vec<_>>(), [500, 2000, 2000]);
    assert_eq!(a.steps[1].summary, ["Spin Rounded Rectangle 3"]);
    assert_eq!(a.steps[2].summary, ["Motion path Rounded Rectangle 4"]);
    assert_eq!(a.transition.unwrap().kind, TransitionKind::Push);
    assert_eq!(a.transition.unwrap().direction, (0.0, -1.0));
    let anim = SlideAnimation::new(pres, &pres.slides[1]);
    assert!(anim.frame(0, 0).shape(3).visible && near(anim.frame(0, 250).shape(3).opacity, 0.5));
    assert!(!anim.frame(1, 0).shape(3).visible, "exit hides the shape after its effect");
    assert!(near(anim.frame(1, 1000).shape(4).rotation, 180.0));
    assert!(near(anim.frame(2, 0).shape(4).rotation, 360.0));
    let end = anim.frame(3, 0).shape(5).offset;
    assert!(near(end.0, 0.4 * pres.size.width) && near(end.1, -0.1 * pres.size.height), "{end:?}");

    // Slide 3: build by paragraph, one paragraph per click; wipe right.
    let a = doc.animation(2).unwrap();
    assert_eq!(a.steps.len(), 3);
    assert_eq!(a.steps[1].summary, ["Fade in Content Placeholder 2 (paragraph 2)"]);
    assert_eq!(a.transition.unwrap(), Transition { kind: TransitionKind::Wipe, duration_ms: 750, direction: (1.0, 0.0) });
    let anim = SlideAnimation::new(pres, &pres.slides[2]);
    for step in 0..=3 {
        let f = anim.frame(step, 0);
        assert!(f.shape(3).visible && f.paragraph(3, 5).is_none());
        let shown: Vec<bool> = (0..3).map(|i| f.paragraph(3, i).unwrap().visible).collect();
        assert_eq!(shown, (0..3).map(|i| i < step).collect::<Vec<_>>(), "step {step}");
    }
    let slides = doc.query(&crate::docs::DataQuery::Slides).unwrap().unwrap();
    assert_eq!(slides[2]["builds"][0][0], "Fade in Content Placeholder 2 (paragraph 1)");

    // Slide 4: transition only.
    assert_eq!(doc.animation(3).unwrap().steps, []);

    // In-test timing: click / with / after + delay, auto steps, wipe, colour change.
    let fade = |spid| format!(r#"<p:animEffect transition="in" filter="fade">{}</p:animEffect>"#, bhvr(spid, 500, 0, ""));
    let wipe = format!(r#"<p:animEffect transition="in" filter="wipe(down)">{}</p:animEffect>"#, bhvr(4, 1000, 0, ""));
    let clr = format!(r#"<p:animClr clrSpc="rgb" dir="cw">{}<p:to><a:srgbClr xmlns:a="a" val="FF0000"/></p:to></p:animClr>"#, bhvr(5, 500, 0, "fillcolor"));
    let timing = [
        click("0", &(effect("entr", 10, "afterEffect", 300, &(show(3, "visible", 0) + &fade(3))))),
        click("indefinite", &(effect("entr", 22, "clickEffect", 0, &(show(4, "visible", 0) + &wipe)) + &effect("exit", 1, "withEffect", 200, &show(3, "hidden", 0)))),
        click("1000", &effect("emph", 1, "afterEffect", 0, &clr)),
    ]
    .concat();
    let slide = with_timing(&doc, &timing);
    let anim = SlideAnimation::new(pres, &slide);
    let steps = anim.steps();
    assert_eq!(steps.iter().map(|s| (s.auto, s.duration_ms)).collect::<Vec<_>>(), [(true, 800), (false, 1000), (true, 1500)]);
    assert_eq!(steps[2].summary, ["Fill colour Rounded Rectangle 4 (not animated)"]);
    assert!(!anim.frame(0, 200).shape(3).visible && anim.frame(0, 400).shape(3).visible);
    let mid = anim.frame(1, 500).shape(4);
    assert_eq!(mid.reveal.map(|r| r.from), Some((0.0, -1.0)));
    assert!(near(mid.reveal.unwrap().progress, 0.5));
    assert!(anim.frame(1, 100).shape(3).visible && !anim.frame(1, 300).shape(3).visible);
    assert_eq!(anim.frame(2, 0).shape(4).reveal, None);

    // Unknown transitions fall back to fade with a note.
    let t = SlideTransition { effect: Some("vortex".into()), speed: "med".into(), duration_ms: 1500, direction: Some("l".into()), options: Vec::new(), advance_on_click: true, advance_after_ms: None };
    let (tr, note) = transition(&t);
    assert_eq!((tr.kind, tr.duration_ms, tr.direction), (TransitionKind::Fade, 1500, (0.0, 0.0)));
    assert!(note.unwrap().contains("vortex"));
    let cover = transition(&SlideTransition { effect: Some("cover".into()), direction: Some("rd".into()), ..t }).0;
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    assert!(near(cover.direction.0, diagonal) && near(cover.direction.1, diagonal));
}
