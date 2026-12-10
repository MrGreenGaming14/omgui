use super::*;
use crate::docs::pptx::theme::{ClrMap, Theme};
use crate::docs::pptx::xml::parse;

fn effect(id: u32, node_type: &str, delay: &str, preset: &str, spid: u32, behaviours: &str) -> String {
    format!(
        r#"<p:par><p:cTn id="{id}" fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="{}" {preset} grpId="0" nodeType="{node_type}"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#,
        id + 1,
        behaviours.replace("SPID", &spid.to_string())
    )
}

#[test]
fn click_with_and_after_effects_form_a_tree_with_targets_and_behaviours() {
    let fade = r#"<p:set><p:cBhvr><p:cTn id="90" dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="SPID"><p:txEl><p:pRg st="1" end="2"/></p:txEl></p:spTgt></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set><p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="91" dur="500"/><p:tgtEl><p:spTgt spid="SPID"/></p:tgtEl></p:cBhvr></p:animEffect>"#;
    let fly = r##"<p:anim calcmode="lin" valueType="num"><p:cBhvr additive="base"><p:cTn id="92" dur="750" fill="hold"/><p:tgtEl><p:spTgt spid="SPID"/></p:tgtEl><p:attrNameLst><p:attrName>ppt_y</p:attrName></p:attrNameLst></p:cBhvr><p:tavLst><p:tav tm="0"><p:val><p:strVal val="1+#ppt_h/2"/></p:val></p:tav><p:tav tm="100000"><p:val><p:strVal val="#ppt_y"/></p:val></p:tav></p:tavLst></p:anim>"##;
    let spin = r#"<p:animRot by="21600000"><p:cBhvr><p:cTn id="93" dur="2000" repeatCount="2000"/><p:tgtEl><p:spTgt spid="SPID"/></p:tgtEl></p:cBhvr></p:animRot><p:animScale><p:cBhvr><p:cTn id="94" dur="2000"/><p:tgtEl><p:spTgt spid="SPID"/></p:tgtEl></p:cBhvr><p:by x="150000" y="150000"/></p:animScale><p:animMotion origin="layout" path="M 0 0 L 0.25 -0.1 C 0.3 0 0.4 0 0.5 0.5 E"><p:cBhvr><p:cTn id="95" dur="2000"/><p:tgtEl><p:spTgt spid="SPID"/></p:tgtEl></p:cBhvr></p:animMotion>"#;
    let timing = format!(
        r#"<p:timing xmlns:p="p"><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>
            <p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst>{}{}</p:childTnLst></p:cTn></p:par>
            <p:par><p:cTn id="20" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par>
            </p:childTnLst></p:cTn><p:prevCondLst><p:cond evt="onPrev" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:prevCondLst><p:nextCondLst><p:cond evt="onNext" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:nextCondLst></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst>
            <p:bldLst><p:bldP spid="4" grpId="0" build="p"/></p:bldLst></p:timing>"#,
        effect(4, "clickEffect", "0", r#"presetID="10" presetClass="entr" presetSubtype="0""#, 4, fade),
        effect(6, "withEffect", "0", r#"presetID="2" presetClass="entr" presetSubtype="4""#, 5, fly),
        effect(21, "afterEffect", "500", r#"presetID="8" presetClass="emph" presetSubtype="0""#, 6, spin),
    );
    let (theme, map) = (Theme::default(), ClrMap::default());
    let t = parse_timing(&parse(&timing).unwrap(), Colors { theme: &theme, map: &map, placeholder: None });
    assert_eq!(t.builds, [BuildParagraph { shape: 4, group_id: 0, build: "p".into(), animate_background: false, reverse: false }]);
    let Some(TimeNode::Par(root)) = &t.root else { panic!("root par") };
    assert_eq!((root.common.node_type, root.common.duration), (Some(NodeType::TimingRoot), Some(Time::Indefinite)));
    let TimeNode::Seq(main) = &root.children[0] else { panic!("main seq") };
    assert_eq!((main.common.node_type, main.concurrent, main.next_action.as_deref()), (Some(NodeType::MainSequence), true, Some("seek")));
    assert_eq!(main.next_conditions[0].event.as_deref(), Some("onNext"));
    let clicks: Vec<_> = main.children.iter().map(|c| match c { TimeNode::Par(p) => p, _ => panic!("click par") }).collect();
    assert_eq!(clicks.iter().map(|c| c.common.start[0].delay).collect::<Vec<_>>(), [Time::Indefinite, Time::Indefinite]);

    let effects: Vec<(&CommonTime, &[TimeNode])> = clicks
        .iter()
        .flat_map(|c| &c.children)
        .map(|g| match g {
            TimeNode::Par(g) => match &g.children[0] {
                TimeNode::Par(e) => (&e.common, e.children.as_slice()),
                _ => panic!("effect par"),
            },
            _ => panic!("group par"),
        })
        .collect();
    let kinds: Vec<_> = effects.iter().map(|(c, _)| (c.node_type, c.preset_class, c.preset_id)).collect();
    assert_eq!(
        kinds,
        [
            (Some(NodeType::ClickEffect), Some(PresetClass::Entrance), Some(10)),
            (Some(NodeType::WithEffect), Some(PresetClass::Entrance), Some(2)),
            (Some(NodeType::AfterEffect), Some(PresetClass::Emphasis), Some(8)),
        ]
    );
    let TimeNode::Behavior(set) = &effects[0].1[0] else { panic!() };
    assert_eq!(set.target, Some(Target { shape: 4, sub: TargetSub::Paragraphs(1, 2) }));
    assert_eq!((set.attributes.as_slice(), &set.kind), (&["style.visibility".to_owned()][..], &BehaviorKind::Set(AnimValue::Str("visible".into()))));
    let TimeNode::Behavior(fade) = &effects[0].1[1] else { panic!() };
    assert_eq!(fade.kind, BehaviorKind::Effect { transition: Some("in".into()), filter: Some("fade".into()), progress: None });
    assert_eq!(fade.common.duration, Some(Time::Ms(500)));
    let TimeNode::Behavior(fly) = &effects[1].1[0] else { panic!() };
    let BehaviorKind::Anim { keyframes, .. } = &fly.kind else { panic!() };
    assert_eq!(keyframes.iter().map(|k| k.time).collect::<Vec<_>>(), [Some(0.0), Some(1.0)]);
    assert_eq!(keyframes[0].value, AnimValue::Str("1+#ppt_h/2".into()));
    let behaviours: Vec<_> = effects[2].1.iter().map(|b| match b { TimeNode::Behavior(b) => b, _ => panic!() }).collect();
    assert_eq!(behaviours[0].kind, BehaviorKind::Rotate { from: None, to: None, by: Some(360.0) });
    assert_eq!(behaviours[0].common.repeat_count, Some(2.0));
    assert_eq!(behaviours[1].kind, BehaviorKind::Scale { from: None, to: None, by: Some((1.5, 1.5)), zoom_contents: false });
    let BehaviorKind::Motion { path, .. } = &behaviours[2].kind else { panic!() };
    assert_eq!(path, &[MotionSegment::Move(0.0, 0.0), MotionSegment::Line(0.25, -0.1), MotionSegment::Cubic((0.3, 0.0), (0.4, 0.0), (0.5, 0.5))]);
    assert_eq!(effects[2].0.start[0].delay, Time::Ms(0));
    let after = match &clicks[1].children[0] { TimeNode::Par(p) => p.common.start[0].delay, _ => panic!() };
    assert_eq!(after, Time::Ms(500));

    let transition = parse_transition(&parse(r#"<p:transition xmlns:p="p" xmlns:p14="p14" spd="slow" p14:dur="1200" advTm="3000"><p14:vortex dir="r"/></p:transition>"#).unwrap());
    assert_eq!(
        (transition.effect.as_deref(), transition.duration_ms, transition.direction.as_deref(), transition.advance_after_ms),
        (Some("vortex"), 1200, Some("r"), Some(3000))
    );
    let plain = parse_transition(&parse(r#"<p:transition spd="med"><p:push dir="u"/></p:transition>"#).unwrap());
    assert_eq!((plain.effect.as_deref(), plain.duration_ms, plain.advance_on_click), (Some("push"), 750, true));
}
