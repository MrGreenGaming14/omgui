//! `p:timing` → [`Timing`] tree and `p:transition` → [`SlideTransition`].

use super::model::*;
use super::theme::Colors;
use super::xml::Node;

pub(crate) fn parse_timing(node: &Node, colors: Colors<'_>) -> Timing {
    let root = node.path(&["tnLst"]).and_then(|l| l.children.iter().find_map(|c| time_node(c, colors)));
    let builds = node
        .child("bldLst")
        .map(|l| {
            l.all("bldP")
                .filter_map(|b| {
                    Some(BuildParagraph {
                        shape: b.attr("spid")?.parse().ok()?,
                        group_id: b.int("grpId").unwrap_or(0) as u32,
                        build: b.attr("build").unwrap_or("whole").to_owned(),
                        animate_background: b.flag("animBg").unwrap_or(false),
                        reverse: b.flag("rev").unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Timing { root, builds }
}

fn children(node: &Node, colors: Colors<'_>) -> Vec<TimeNode> {
    node.path(&["cTn", "childTnLst"]).map(|l| l.children.iter().filter_map(|c| time_node(c, colors)).collect()).unwrap_or_default()
}

fn time_node(node: &Node, colors: Colors<'_>) -> Option<TimeNode> {
    let common = || common_time(node.child("cTn"));
    Some(match node.name.as_str() {
        "par" => TimeNode::Par(Container { common: common(), children: children(node, colors) }),
        "excl" => TimeNode::Excl(Container { common: common(), children: children(node, colors) }),
        "seq" => TimeNode::Seq(Sequence {
            common: common(),
            children: children(node, colors),
            concurrent: node.flag("concurrent").unwrap_or(false),
            next_action: node.attr("nextAc").map(str::to_owned),
            prev_action: node.attr("prevAc").map(str::to_owned),
            next_conditions: conditions(node.child("nextCondLst")),
            prev_conditions: conditions(node.child("prevCondLst")),
        }),
        "audio" | "video" | "cmd" => {
            let base = node.child("cMediaNode").unwrap_or(node);
            let behavior = node.child("cBhvr").or_else(|| base.child("cBhvr"));
            TimeNode::Media {
                common: common_time(base.child("cTn").or_else(|| behavior.and_then(|b| b.child("cTn")))),
                target: base.child("tgtEl").or_else(|| behavior.and_then(|b| b.child("tgtEl"))).and_then(target),
                command: node.attr("cmd").map(|c| format!("{}:{c}", node.attr("type").unwrap_or("call"))),
            }
        }
        _ => TimeNode::Behavior(behavior(node, colors)?),
    })
}

fn behavior(node: &Node, colors: Colors<'_>) -> Option<Behavior> {
    let bhvr = node.child("cBhvr")?;
    let point = |name: &str| {
        // `<p:from><p:pt x y/></p:from>`
        let p = node.child(name)?;
        let p = p.child("pt").unwrap_or(p);
        Some((p.num("x").unwrap_or(100_000.0) as f32 / 100_000.0, p.num("y").unwrap_or(100_000.0) as f32 / 100_000.0))
    };
    let angle = |name: &str| node.num(name).map(|v| v as f32 / 60_000.0);
    let str_attr = |name: &str| node.attr(name).map(str::to_owned);
    let kind = match node.name.as_str() {
        "set" => BehaviorKind::Set(node.child("to").map_or(AnimValue::None, |v| value(v, colors))),
        "anim" => BehaviorKind::Anim {
            calc_mode: str_attr("calcmode"),
            value_type: str_attr("valueType"),
            from: str_attr("from"),
            to: str_attr("to"),
            by: str_attr("by"),
            keyframes: node
                .child("tavLst")
                .map(|l| {
                    l.all("tav")
                        .map(|tav| Keyframe {
                            time: match tav.attr("tm") {
                                Some("indefinite") | None => None,
                                Some(t) => t.parse::<f32>().ok().map(|t| t / 100_000.0),
                            },
                            value: tav.child("val").map_or(AnimValue::None, |v| value(v, colors)),
                            formula: tav.attr("fmla").map(str::to_owned),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        "animEffect" => BehaviorKind::Effect {
            transition: str_attr("transition"),
            filter: str_attr("filter"),
            progress: node.child("progress").map(|v| value(v, colors)),
        },
        "animScale" => BehaviorKind::Scale {
            from: point("from"),
            to: point("to"),
            by: point("by"),
            zoom_contents: node.flag("zoomContents").unwrap_or(false),
        },
        "animRot" => BehaviorKind::Rotate { from: angle("from"), to: angle("to"), by: angle("by") },
        "animMotion" => BehaviorKind::Motion {
            path: node.attr("path").map(motion_path).unwrap_or_default(),
            origin: str_attr("origin"),
            path_edit_mode: str_attr("pathEditMode"),
            rotate: angle("rAng").unwrap_or(0.0),
        },
        "animClr" => BehaviorKind::Color {
            space: str_attr("clrSpc"),
            direction: str_attr("dir"),
            from: node.child("from").and_then(|f| colors.color_in(f)),
            to: node.child("to").and_then(|f| colors.color_in(f)),
            by: node.child("by").and_then(|b| b.children.first()).map(|c| {
                c.attrs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ")
            }),
        },
        _ => return None,
    };
    Some(Behavior {
        common: common_time(bhvr.child("cTn")),
        target: bhvr.child("tgtEl").and_then(target),
        attributes: bhvr
            .child("attrNameLst")
            .map(|l| l.all("attrName").map(|a| a.text.trim().to_owned()).collect())
            .unwrap_or_default(),
        additive: bhvr.attr("additive").map(str::to_owned),
        kind,
    })
}

fn value(node: &Node, colors: Colors<'_>) -> AnimValue {
    let Some(v) = node.children.first() else { return AnimValue::None };
    let val = v.attr("val");
    match v.name.as_str() {
        "strVal" => AnimValue::Str(val.unwrap_or_default().to_owned()),
        "fltVal" => val.and_then(|s| s.parse().ok()).map_or(AnimValue::None, AnimValue::Float),
        "intVal" => val.and_then(|s| s.parse().ok()).map_or(AnimValue::None, AnimValue::Int),
        "boolVal" => AnimValue::Bool(matches!(val, Some("1" | "true"))),
        "clrVal" => colors.color_in(v).map_or(AnimValue::None, AnimValue::Color),
        _ => AnimValue::None,
    }
}

fn time(v: Option<&str>) -> Option<Time> {
    match v? {
        "indefinite" => Some(Time::Indefinite),
        v => v.trim().parse::<i64>().ok().map(|ms| Time::Ms(ms.max(0) as u32)),
    }
}

fn common_time(ctn: Option<&Node>) -> CommonTime {
    let Some(ctn) = ctn else { return CommonTime::default() };
    let uint = |name| ctn.int(name).map(|v| v.max(0) as u32);
    CommonTime {
        id: uint("id").unwrap_or(0),
        preset_class: ctn.attr("presetClass").and_then(|c| {
            Some(match c {
                "entr" => PresetClass::Entrance,
                "exit" => PresetClass::Exit,
                "emph" => PresetClass::Emphasis,
                "path" => PresetClass::Path,
                "verb" => PresetClass::Verb,
                "mediacall" => PresetClass::MediaCall,
                _ => return None,
            })
        }),
        preset_id: uint("presetID"),
        preset_subtype: uint("presetSubtype"),
        node_type: ctn.attr("nodeType").and_then(|t| {
            Some(match t {
                "clickEffect" => NodeType::ClickEffect,
                "withEffect" => NodeType::WithEffect,
                "afterEffect" => NodeType::AfterEffect,
                "mainSeq" => NodeType::MainSequence,
                "interactiveSeq" => NodeType::InteractiveSequence,
                "clickPar" => NodeType::ClickPar,
                "withGroup" => NodeType::WithGroup,
                "afterGroup" => NodeType::AfterGroup,
                "tmRoot" => NodeType::TimingRoot,
                _ => return None,
            })
        }),
        duration: time(ctn.attr("dur")),
        repeat_count: ctn.attr("repeatCount").and_then(|r| match r {
            "indefinite" => Some(f32::INFINITY),
            r => r.parse::<f32>().ok().map(|v| v / 1000.0),
        }),
        fill: ctn.attr("fill").map(str::to_owned),
        restart: ctn.attr("restart").map(str::to_owned),
        accelerate: ctn.num("accel").unwrap_or(0.0) as f32 / 100_000.0,
        decelerate: ctn.num("decel").unwrap_or(0.0) as f32 / 100_000.0,
        auto_reverse: ctn.flag("autoRev").unwrap_or(false),
        group_id: uint("grpId"),
        start: conditions(ctn.child("stCondLst")),
        end: conditions(ctn.child("endCondLst")),
    }
}

fn conditions(list: Option<&Node>) -> Vec<Condition> {
    let Some(list) = list else { return Vec::new() };
    list.all("cond")
        .map(|c| Condition {
            delay: time(c.attr("delay")).unwrap_or(Time::Ms(0)),
            event: c.attr("evt").map(str::to_owned),
            node: c.child("tn").and_then(|t| t.int("val")).map(|v| v.max(0) as u32),
            target: c.child("tgtEl").and_then(target),
        })
        .collect()
}

fn target(tgt: &Node) -> Option<Target> {
    let sp = tgt.child("spTgt")?;
    let shape = sp.attr("spid")?.trim().parse().ok()?;
    let range = |n: &Node| (n.int("st").unwrap_or(0).max(0) as u32, n.int("end").unwrap_or(0).max(0) as u32);
    let sub = if sp.child("bg").is_some() {
        TargetSub::Background
    } else if let Some(el) = sp.child("txEl") {
        match (el.child("pRg"), el.child("charRg")) {
            (Some(p), _) => {
                let (s, e) = range(p);
                TargetSub::Paragraphs(s, e)
            }
            (None, Some(c)) => {
                let (s, e) = range(c);
                TargetSub::Characters(s, e)
            }
            _ => TargetSub::Whole,
        }
    } else if let Some(sub) = sp.child("subSp") {
        TargetSub::SubShape(sub.attr("spid").unwrap_or_default().to_owned())
    } else {
        TargetSub::Whole
    };
    Some(Target { shape, sub })
}

/// `animMotion path`: `M x y L x y C x1 y1 x2 y2 x y Z E`, coordinates as slide fractions
/// (lower-case commands are relative).
pub(crate) fn motion_path(path: &str) -> Vec<MotionSegment> {
    let mut tokens = Vec::new();
    let mut number = String::new();
    for ch in path.chars() {
        if ch.is_ascii_alphabetic() && ch != 'e' || ch == 'E' && number.is_empty() {
            if !number.is_empty() {
                tokens.push(std::mem::take(&mut number));
            }
            tokens.push(ch.to_string());
        } else if ch.is_whitespace() || ch == ',' {
            if !number.is_empty() {
                tokens.push(std::mem::take(&mut number));
            }
        } else if ch == '-' && !number.is_empty() && !number.ends_with('e') {
            tokens.push(std::mem::take(&mut number));
            number.push(ch);
        } else {
            number.push(ch);
        }
    }
    if !number.is_empty() {
        tokens.push(number);
    }
    let mut out = Vec::new();
    let (mut cmd, mut i, mut cur) = ('M', 0, (0.0f32, 0.0f32));
    let mut start = cur;
    while i < tokens.len() {
        if let Some(c) = tokens[i].chars().next().filter(|c| c.is_ascii_alphabetic() && tokens[i].len() == 1) {
            cmd = c;
            i += 1;
            if matches!(c, 'Z' | 'z') {
                out.push(MotionSegment::Close);
                cur = start;
            }
            continue;
        }
        let rel = cmd.is_ascii_lowercase();
        let need = match cmd.to_ascii_uppercase() {
            'M' | 'L' => 2,
            'C' => 6,
            _ => {
                i += 1;
                continue;
            }
        };
        let nums: Vec<f32> = tokens[i..].iter().take(need).map_while(|t| t.parse().ok()).collect();
        if nums.len() < need {
            break;
        }
        i += need;
        let at = |k: usize| if rel { (cur.0 + nums[k], cur.1 + nums[k + 1]) } else { (nums[k], nums[k + 1]) };
        match cmd.to_ascii_uppercase() {
            'M' => {
                cur = at(0);
                start = cur;
                out.push(MotionSegment::Move(cur.0, cur.1));
                cmd = if rel { 'l' } else { 'L' };
            }
            'L' => {
                cur = at(0);
                out.push(MotionSegment::Line(cur.0, cur.1));
            }
            _ => {
                let (a, b, c) = (at(0), at(2), at(4));
                cur = c;
                out.push(MotionSegment::Cubic(a, b, c));
            }
        }
    }
    out
}

/// `p:transition` (after `mc:AlternateContent` resolution, so p14 effects arrive as elements).
pub(crate) fn parse_transition(node: &Node) -> SlideTransition {
    let speed = node.attr("spd").unwrap_or("fast").to_owned();
    let speed_ms = match speed.as_str() {
        "slow" => 1000,
        "med" => 750,
        _ => 500,
    };
    let effect = node.children.iter().find(|c| !matches!(c.name.as_str(), "sndAc" | "extLst" | super::xml::UNSUPPORTED));
    SlideTransition {
        effect: effect.map(|e| e.name.clone()),
        duration_ms: node
            .attr("dur")
            .or_else(|| node.rel_attr("dur"))
            .and_then(|d| d.trim().parse::<u32>().ok())
            .unwrap_or(speed_ms),
        speed,
        direction: effect.and_then(|e| e.attr("dir")).map(str::to_owned),
        options: effect
            .map(|e| e.attrs.iter().filter(|(k, _)| k != "dir" && !k.starts_with("xmlns")).cloned().collect())
            .unwrap_or_default(),
        advance_on_click: node.flag("advClick").unwrap_or(true),
        advance_after_ms: node.int("advTm").map(|t| t.max(0) as u32),
    }
}

#[cfg(test)]
mod tests {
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
}
