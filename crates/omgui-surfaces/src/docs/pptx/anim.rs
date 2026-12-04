//! Animation engine: the `p:timing` tree → click steps ([`AnimationStep`]) and per-shape /
//! per-paragraph [`ShapeState`]s at any instant, plus `p:transition` → [`Transition`].
//!
//! Behaviours are evaluated generically (so presets come out right from the file's own
//! keyframes and formulas): `set`/`anim` on `style.visibility`, `style.opacity`, `ppt_x`,
//! `ppt_y`, `ppt_w`, `ppt_h`, `r`/`style.rotation`; `animEffect` `fade`, `wipe(dir)` (a
//! [`Reveal`]) and `barn(…)` (split, drawn as a one-axis scale from the centre); `animScale`;
//! `animRot`; `animMotion` (path walked at constant speed). Colour, font and other attribute
//! changes, the remaining `animEffect` filters (blinds, dissolve, wheel, …), media and OLE verbs
//! are reported as ` (not animated)`; their visibility changes still apply. Time runs linearly:
//! `accel`/`decel` easing is ignored. `repeatCount` and `autoRev` are honoured; an indefinite
//! repeat counts one cycle toward the step's duration.
//!
//! A click par starts on its first definite start condition (PowerPoint writes
//! `<p:cond delay="indefinite"/><p:cond evt="onBegin" delay="0">` when the first effect is
//! With/After Previous), so such a par is an automatic step. Trigger-driven effects
//! (`interactiveSeq`) can't be fired in the viewer: their shapes stay in their unanimated state
//! (entrances are not hidden) and each effect is listed as `… on click of <trigger> (not
//! animated)` in the first step's summary, or as a notice when the slide has no click steps.

use super::model::*;
use crate::docs::{AnimationStep, Transition, TransitionKind};
use std::collections::{HashMap, HashSet};

/// A shape (`None`) or one of its paragraphs.
type Key = (u32, Option<usize>);

struct Item<'a> {
    begin: f32,
    /// One cycle.
    dur: f32,
    repeat: f32,
    reverse: bool,
    bhv: &'a Behavior,
}

impl Item<'_> {
    fn total(&self) -> f32 {
        let cycles = if self.repeat.is_finite() { self.repeat.max(0.0) } else { 1.0 };
        self.dur * cycles * if self.reverse { 2.0 } else { 1.0 }
    }

    /// Progress 0..=1 at local time `t` (ms since the step began), with repeat and auto-reverse.
    fn progress(&self, t: f32) -> f32 {
        let local = t - self.begin;
        if self.dur <= 0.0 {
            return 1.0;
        }
        if self.repeat.is_finite() && local >= self.total() {
            return if self.reverse { 0.0 } else { 1.0 };
        }
        if !self.repeat.is_finite() && t == f32::INFINITY {
            return if self.reverse { 0.0 } else { 1.0 };
        }
        let span = self.dur * if self.reverse { 2.0 } else { 1.0 };
        let phase = (local % span) / self.dur;
        if phase > 1.0 { 2.0 - phase } else { phase }
    }

    fn ended(&self, t: f32) -> bool {
        t == f32::INFINITY || self.repeat.is_finite() && t - self.begin >= self.total()
    }
}

struct Effect<'a> {
    step: usize,
    class: Option<PresetClass>,
    preset_id: Option<u32>,
    begin: f32,
    end: f32,
    remove: bool,
    supported: bool,
    media: bool,
    items: Vec<Item<'a>>,
}

impl Effect<'_> {
    fn keys(&self, paragraphs: &dyn Fn(u32) -> usize) -> Vec<Key> {
        let mut keys = Vec::new();
        for item in &self.items {
            for k in target_keys(item.bhv.target.as_ref(), paragraphs) {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        keys
    }
}

fn target_keys(target: Option<&Target>, paragraphs: &dyn Fn(u32) -> usize) -> Vec<Key> {
    let Some(t) = target else { return Vec::new() };
    match t.sub {
        TargetSub::Paragraphs(st, end) => {
            let last = (end as usize).min(paragraphs(t.shape).saturating_sub(1).max(st as usize));
            (st as usize..=last).map(|i| (t.shape, Some(i))).collect()
        }
        _ => vec![(t.shape, None)],
    }
}

struct Plan {
    auto: bool,
    duration: f32,
}

/// Geometry an animation needs about one shape.
#[derive(Copy, Clone)]
struct Geo {
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
}

/// A slide's animation, ready to answer step lists and frame states.
pub(crate) struct SlideAnimation<'a> {
    effects: Vec<Effect<'a>>,
    plans: Vec<Plan>,
    hidden: HashSet<Key>,
    /// Trigger-driven effects, described for the step list or notices.
    interactive: Vec<String>,
    names: HashMap<u32, &'a str>,
    paragraphs: HashMap<u32, usize>,
    geo: HashMap<u32, Geo>,
    size: (f32, f32),
}

/// Shape and paragraph states at one instant.
pub(crate) struct Frame {
    shapes: HashMap<u32, ShapeState>,
    paragraphs: HashMap<(u32, usize), ShapeState>,
}

impl Frame {
    pub fn shape(&self, id: u32) -> ShapeState {
        self.shapes.get(&id).copied().unwrap_or_default()
    }

    /// A built paragraph's state composed with its shape's; `None` when the paragraph isn't built separately.
    pub fn paragraph(&self, id: u32, index: usize) -> Option<ShapeState> {
        let p = self.paragraphs.get(&(id, index))?;
        let s = self.shape(id);
        Some(ShapeState {
            visible: s.visible && p.visible,
            opacity: s.opacity * p.opacity,
            offset: (s.offset.0 + p.offset.0, s.offset.1 + p.offset.1),
            scale: (s.scale.0 * p.scale.0, s.scale.1 * p.scale.1),
            rotation: s.rotation + p.rotation,
            reveal: p.reveal.or(s.reveal),
        })
    }
}

fn index_elements<'a>(elements: &'a [Element], anim: &mut SlideAnimation<'a>) {
    for e in elements {
        anim.names.entry(e.id).or_insert(&e.name);
        let x = &e.xfrm;
        anim.geo.entry(e.id).or_insert(Geo { cx: x.x + x.width / 2.0, cy: x.y + x.height / 2.0, w: x.width, h: x.height });
        match &e.kind {
            ElementKind::Shape(s) => {
                anim.paragraphs.entry(e.id).or_insert(s.text.as_ref().map_or(0, |t| t.paragraphs.len()));
            }
            ElementKind::Group(children) => index_elements(children, anim),
            _ => {}
        }
    }
}

/// The first definite start delay; `None` when every condition waits indefinitely (a click).
fn delay(c: &CommonTime) -> Option<f32> {
    if c.start.is_empty() {
        return Some(0.0);
    }
    c.start.iter().find_map(|c| match c.delay {
        Time::Ms(d) => Some(d as f32),
        Time::Indefinite => None,
    })
}

fn find_interactive<'a>(node: &'a TimeNode, out: &mut Vec<&'a Sequence>) {
    match node {
        TimeNode::Seq(s) if s.common.node_type == Some(NodeType::InteractiveSequence) => out.push(s),
        TimeNode::Seq(Sequence { children, .. }) | TimeNode::Par(Container { children, .. }) | TimeNode::Excl(Container { children, .. }) => {
            children.iter().for_each(|c| find_interactive(c, out));
        }
        _ => {}
    }
}

fn find_main(node: &TimeNode) -> Option<&Sequence> {
    match node {
        TimeNode::Seq(s) if s.common.node_type == Some(NodeType::MainSequence) => Some(s),
        TimeNode::Seq(Sequence { children, .. }) | TimeNode::Par(Container { children, .. }) | TimeNode::Excl(Container { children, .. }) => {
            children.iter().find_map(find_main)
        }
        _ => None,
    }
}

const SUPPORTED_ATTRS: &[&str] = &["style.visibility", "style.opacity", "ppt_x", "ppt_y", "ppt_w", "ppt_h", "r", "style.rotation"];

fn supported(b: &Behavior) -> bool {
    match &b.kind {
        BehaviorKind::Set(_) | BehaviorKind::Anim { .. } => b.attributes.iter().all(|a| SUPPORTED_ATTRS.contains(&a.as_str())),
        BehaviorKind::Effect { filter, .. } => filter.as_deref().is_none_or(|f| f == "fade" || f.starts_with("wipe") || f.starts_with("barn")),
        BehaviorKind::Scale { .. } | BehaviorKind::Rotate { .. } | BehaviorKind::Motion { .. } => true,
        BehaviorKind::Color { .. } => false,
    }
}

struct Builder<'a> {
    effects: Vec<Effect<'a>>,
    step: usize,
}

impl<'a> Builder<'a> {
    fn new_effect(&mut self, c: &CommonTime, begin: f32) -> usize {
        self.effects.push(Effect {
            step: self.step,
            class: c.preset_class,
            preset_id: c.preset_id,
            begin,
            end: begin,
            remove: c.fill.as_deref() == Some("remove"),
            supported: !matches!(c.preset_class, Some(PresetClass::Verb | PresetClass::MediaCall)),
            media: false,
            items: Vec::new(),
        });
        self.effects.len() - 1
    }

    /// Lays `node` out from `begin` (ms into the step); returns its end.
    fn walk(&mut self, node: &'a TimeNode, begin: f32, inherited: Option<f32>, effect: Option<usize>) -> f32 {
        match node {
            TimeNode::Par(Container { common, children }) | TimeNode::Excl(Container { common, children }) => {
                let b = begin + delay(common).unwrap_or(0.0);
                let effect = match effect {
                    None if common.preset_class.is_some() => Some(self.new_effect(common, b)),
                    e => e,
                };
                let own = match common.duration {
                    Some(Time::Ms(d)) => Some(d as f32),
                    _ => None,
                };
                let mut end = b;
                for child in children {
                    end = end.max(self.walk(child, b, own.or(inherited), effect));
                }
                let end = own.map_or(end, |d| b + d);
                if let Some(e) = effect.filter(|&e| self.effects[e].begin == b && common.preset_class.is_some()) {
                    self.effects[e].end = self.effects[e].end.max(end);
                }
                end
            }
            TimeNode::Seq(s) => {
                let mut t = begin + delay(&s.common).unwrap_or(0.0);
                for child in &s.children {
                    t = self.walk(child, t, inherited, effect);
                }
                t
            }
            TimeNode::Behavior(bhv) => {
                let c = &bhv.common;
                let b = begin + delay(c).unwrap_or(0.0);
                let effect = effect.unwrap_or_else(|| self.new_effect(c, b));
                let dur = match c.duration {
                    Some(Time::Ms(d)) => d as f32,
                    Some(Time::Indefinite) => 0.0,
                    None => inherited.unwrap_or(0.0),
                };
                let item = Item { begin: b, dur, repeat: c.repeat_count.unwrap_or(1.0), reverse: c.auto_reverse, bhv };
                let end = b + item.total();
                let e = &mut self.effects[effect];
                e.supported &= supported(bhv);
                e.end = e.end.max(end);
                e.items.push(item);
                end
            }
            TimeNode::Media { common, .. } => {
                let b = begin + delay(common).unwrap_or(0.0);
                let e = match effect {
                    Some(e) => e,
                    None => self.new_effect(common, b),
                };
                self.effects[e].supported = false;
                self.effects[e].media = true;
                b
            }
        }
    }
}

impl<'a> SlideAnimation<'a> {
    pub fn new(pres: &Presentation, slide: &'a SlideModel) -> Self {
        let mut anim = SlideAnimation {
            effects: Vec::new(),
            plans: Vec::new(),
            hidden: HashSet::new(),
            interactive: Vec::new(),
            names: HashMap::new(),
            paragraphs: HashMap::new(),
            geo: HashMap::new(),
            size: (pres.size.width, pres.size.height),
        };
        index_elements(&slide.elements, &mut anim);
        let root = slide.timing.as_ref().and_then(|t| t.root.as_ref());
        if let Some(root) = root {
            let mut seqs = Vec::new();
            find_interactive(root, &mut seqs);
            let paragraphs = |id: u32| anim.paragraphs.get(&id).copied().unwrap_or(0);
            let mut described = Vec::new();
            for seq in seqs {
                let trigger = seq.common.start.iter().find_map(|c| c.target.as_ref()).map_or_else(|| "a shape".to_owned(), |t| anim.name(t.shape));
                let mut builder = Builder { effects: Vec::new(), step: 0 };
                for child in &seq.children {
                    builder.walk(child, 0.0, None, None);
                }
                for e in builder.effects.iter().filter(|e| e.class.is_some() || e.media) {
                    described.push(format!("{} on click of {trigger} (not animated)", anim.describe(e, &paragraphs)));
                }
            }
            anim.interactive = described;
        }
        let Some(main) = root.and_then(find_main) else { return anim };
        let mut builder = Builder { effects: Vec::new(), step: 0 };
        for (step, click) in main.children.iter().enumerate() {
            builder.step = step;
            let (auto, start) = match click {
                TimeNode::Par(c) | TimeNode::Excl(c) => (delay(&c.common).is_some(), delay(&c.common).unwrap_or(0.0)),
                _ => (false, 0.0),
            };
            // The click par's own delay is the wait before an automatic step.
            let end = match click {
                TimeNode::Par(Container { children, .. }) | TimeNode::Excl(Container { children, .. }) => {
                    children.iter().fold(start, |end, child| end.max(builder.walk(child, start, None, None)))
                }
                node => builder.walk(node, 0.0, None, None),
            };
            anim.plans.push(Plan { auto, duration: end });
        }
        anim.effects = builder.effects;
        anim.effects.sort_by(|a, b| (a.step, a.begin).partial_cmp(&(b.step, b.begin)).unwrap_or(std::cmp::Ordering::Equal));
        // Shapes whose first effect is an entrance start hidden.
        let mut seen = HashSet::new();
        let counts = anim.paragraphs.clone();
        let paragraphs = |id: u32| counts.get(&id).copied().unwrap_or(0);
        for e in &anim.effects {
            for key in e.keys(&paragraphs) {
                if seen.insert(key) && e.class == Some(PresetClass::Entrance) {
                    anim.hidden.insert(key);
                }
            }
        }
        anim
    }

    pub fn steps(&self) -> Vec<AnimationStep> {
        let paragraphs = |id: u32| self.paragraphs.get(&id).copied().unwrap_or(0);
        let mut steps: Vec<AnimationStep> = self
            .plans
            .iter()
            .enumerate()
            .map(|(i, plan)| AnimationStep {
                duration_ms: plan.duration.max(0.0).round() as u32,
                auto: plan.auto,
                summary: self.effects.iter().filter(|e| e.step == i && (e.class.is_some() || e.media)).map(|e| self.summary(e, &paragraphs)).collect(),
            })
            .collect();
        if let Some(first) = steps.first_mut() {
            first.summary.extend(self.interactive.iter().cloned());
        }
        steps
    }

    /// Trigger-driven effects as notices, for slides with no click steps to list them under.
    pub fn notices(&self) -> Vec<String> {
        if self.plans.is_empty() { self.interactive.clone() } else { Vec::new() }
    }

    fn name(&self, id: u32) -> String {
        self.names.get(&id).filter(|n| !n.is_empty()).map_or_else(|| format!("shape {id}"), |n| (*n).to_owned())
    }

    fn summary(&self, e: &Effect<'_>, paragraphs: &dyn Fn(u32) -> usize) -> String {
        let text = self.describe(e, paragraphs);
        if e.supported { text } else { format!("{text} (not animated)") }
    }

    fn describe(&self, e: &Effect<'_>, paragraphs: &dyn Fn(u32) -> usize) -> String {
        let keys = e.keys(paragraphs);
        let name = keys.first().map(|(id, _)| self.name(*id)).unwrap_or_else(|| "slide".to_owned());
        let paras: Vec<usize> = keys.iter().filter_map(|k| k.1).collect();
        let target = match paras.as_slice() {
            [] => name,
            [p] => format!("{name} (paragraph {})", p + 1),
            [first, .., last] => format!("{name} (paragraphs {}–{})", first + 1, last + 1),
        };
        match e.class {
            Some(PresetClass::Entrance) => format!("{} in {target}", preset_name(PresetClass::Entrance, e.preset_id)),
            Some(PresetClass::Exit) => format!("{} out {target}", preset_name(PresetClass::Exit, e.preset_id)),
            Some(PresetClass::Emphasis) => format!("{} {target}", preset_name(PresetClass::Emphasis, e.preset_id)),
            Some(PresetClass::Path) => format!("Motion path {target}"),
            Some(PresetClass::Verb) => format!("Verb {target}"),
            Some(PresetClass::MediaCall) | None => format!("Play media {target}"),
        }
    }

    /// States after `step` complete click steps and `elapsed_ms` into the next one.
    pub fn frame(&self, step: usize, elapsed_ms: u32) -> Frame {
        let paragraphs = |id: u32| self.paragraphs.get(&id).copied().unwrap_or(0);
        let mut acc: HashMap<Key, Acc> = self.hidden.iter().map(|k| (*k, Acc { visible: false, ..Acc::default() })).collect();
        for e in self.effects.iter().filter(|e| e.step <= step) {
            let t = if e.step < step { f32::INFINITY } else { elapsed_ms as f32 };
            if t <= e.begin {
                continue;
            }
            if e.class == Some(PresetClass::Entrance) {
                for key in e.keys(&paragraphs) {
                    acc.entry(key).or_default().visible = true;
                }
            }
            for item in &e.items {
                if t <= item.begin || item.ended(t) && (e.remove || item.bhv.common.fill.as_deref() == Some("remove")) {
                    continue;
                }
                let p = item.progress(t);
                for key in target_keys(item.bhv.target.as_ref(), &paragraphs) {
                    let geo = self.geo.get(&key.0).copied().unwrap_or(Geo { cx: 0.0, cy: 0.0, w: 0.0, h: 0.0 });
                    self.apply(acc.entry(key).or_default(), item.bhv, p, geo);
                }
            }
            if e.class == Some(PresetClass::Exit) && t >= e.end && !e.remove {
                for key in e.keys(&paragraphs) {
                    acc.entry(key).or_default().visible = false;
                }
            }
        }
        let mut frame = Frame { shapes: HashMap::new(), paragraphs: HashMap::new() };
        for ((id, para), a) in acc {
            match para {
                None => frame.shapes.insert(id, a.state()),
                Some(i) => frame.paragraphs.insert((id, i), a.state()),
            };
        }
        frame
    }

    fn apply(&self, acc: &mut Acc, bhv: &Behavior, p: f32, geo: Geo) {
        let (sw, sh) = self.size;
        let vars = Vars { x: geo.cx / sw, y: geo.cy / sh, w: geo.w / sw, h: geo.h / sh };
        match &bhv.kind {
            BehaviorKind::Set(value) => {
                for attr in &bhv.attributes {
                    acc.set(attr, value_of(value, &vars, None), str_of(value), &vars, (sw, sh));
                }
            }
            BehaviorKind::Anim { calc_mode, from, to, by, keyframes, .. } => {
                let discrete = calc_mode.as_deref() == Some("discrete");
                for attr in &bhv.attributes {
                    let base = vars.base(attr);
                    let (num, text) = if keyframes.is_empty() {
                        let from = from.as_deref().and_then(|f| eval(f, &vars, None)).unwrap_or(base);
                        let to = to.as_deref().and_then(|f| eval(f, &vars, None)).or_else(|| by.as_deref().and_then(|b| eval(b, &vars, None)).map(|b| from + b));
                        (to.map(|to| if discrete { if p >= 1.0 { to } else { from } } else { from + (to - from) * p }), None)
                    } else {
                        keyframe_value(keyframes, p, discrete, &vars)
                    };
                    acc.set(attr, num, text, &vars, (sw, sh));
                }
            }
            BehaviorKind::Effect { transition, filter, .. } => {
                let out = transition.as_deref() == Some("out");
                let shown = if out { 1.0 - p } else { p };
                match filter.as_deref() {
                    Some("fade") => acc.fade = shown,
                    Some(f) if f.starts_with("wipe") => {
                        let from = match f {
                            "wipe(up)" => (0.0, 1.0),
                            "wipe(left)" => (1.0, 0.0),
                            "wipe(right)" => (-1.0, 0.0),
                            _ => (0.0, -1.0),
                        };
                        acc.reveal = (shown < 1.0).then_some(Reveal { progress: shown, from });
                    }
                    Some(f) if f.starts_with("barn") => {
                        acc.split = if f.contains("Horizontal") { (1.0, shown) } else { (shown, 1.0) };
                    }
                    _ => {}
                }
            }
            BehaviorKind::Scale { from, to, by, .. } => {
                let from = from.unwrap_or((1.0, 1.0));
                let to = to.or_else(|| by.map(|b| (from.0 * b.0, from.1 * b.1))).unwrap_or(from);
                acc.scale_mult.0 *= from.0 + (to.0 - from.0) * p;
                acc.scale_mult.1 *= from.1 + (to.1 - from.1) * p;
            }
            BehaviorKind::Rotate { from, to, by } => {
                let from = from.unwrap_or(0.0);
                let to = to.or(by.map(|b| from + b)).unwrap_or(from);
                acc.rotation += from + (to - from) * p;
            }
            BehaviorKind::Motion { path, .. } => {
                let (x, y) = path_point(path, p);
                acc.motion.0 += x * sw;
                acc.motion.1 += y * sh;
            }
            BehaviorKind::Color { .. } => {}
        }
    }
}

/// Running state of one key while effects are applied in order.
#[derive(Clone, Copy)]
struct Acc {
    visible: bool,
    opacity: f32,
    fade: f32,
    fly: (f32, f32),
    motion: (f32, f32),
    scale_ppt: (f32, f32),
    scale_mult: (f32, f32),
    split: (f32, f32),
    rotation: f32,
    rot_anim: f32,
    reveal: Option<Reveal>,
}

impl Default for Acc {
    fn default() -> Self {
        Self {
            visible: true,
            opacity: 1.0,
            fade: 1.0,
            fly: (0.0, 0.0),
            motion: (0.0, 0.0),
            scale_ppt: (1.0, 1.0),
            scale_mult: (1.0, 1.0),
            split: (1.0, 1.0),
            rotation: 0.0,
            rot_anim: 0.0,
            reveal: None,
        }
    }
}

impl Acc {
    fn set(&mut self, attr: &str, num: Option<f32>, text: Option<&str>, vars: &Vars, (sw, sh): (f32, f32)) {
        match attr {
            "style.visibility" => {
                if let Some(t) = text {
                    self.visible = t == "visible";
                }
            }
            "style.opacity" => self.opacity = num.unwrap_or(self.opacity).clamp(0.0, 1.0),
            "ppt_x" => self.fly.0 = num.map_or(self.fly.0, |v| (v - vars.x) * sw),
            "ppt_y" => self.fly.1 = num.map_or(self.fly.1, |v| (v - vars.y) * sh),
            "ppt_w" if vars.w > 0.0 => self.scale_ppt.0 = num.map_or(self.scale_ppt.0, |v| v / vars.w),
            "ppt_h" if vars.h > 0.0 => self.scale_ppt.1 = num.map_or(self.scale_ppt.1, |v| v / vars.h),
            "r" | "style.rotation" => self.rot_anim = num.unwrap_or(self.rot_anim),
            _ => {}
        }
    }

    fn state(&self) -> ShapeState {
        ShapeState {
            visible: self.visible,
            opacity: (self.opacity * self.fade).clamp(0.0, 1.0),
            offset: (self.fly.0 + self.motion.0, self.fly.1 + self.motion.1),
            scale: (
                self.scale_ppt.0 * self.scale_mult.0 * self.split.0,
                self.scale_ppt.1 * self.scale_mult.1 * self.split.1,
            ),
            rotation: self.rotation + self.rot_anim,
            reveal: self.reveal,
        }
    }
}

/// `#ppt_x` etc.: the shape's centre and size as slide fractions.
struct Vars {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Vars {
    fn base(&self, attr: &str) -> f32 {
        match attr {
            "ppt_x" => self.x,
            "ppt_y" => self.y,
            "ppt_w" => self.w,
            "ppt_h" => self.h,
            "style.opacity" => 1.0,
            _ => 0.0,
        }
    }
}

fn str_of(v: &AnimValue) -> Option<&str> {
    match v {
        AnimValue::Str(s) => Some(s),
        _ => None,
    }
}

fn value_of(v: &AnimValue, vars: &Vars, dollar: Option<f32>) -> Option<f32> {
    match v {
        AnimValue::Str(s) => eval(s, vars, dollar),
        AnimValue::Float(f) => Some(*f as f32),
        AnimValue::Int(i) => Some(*i as f32),
        AnimValue::Bool(b) => Some(f32::from(u8::from(*b))),
        AnimValue::Color(_) | AnimValue::None => None,
    }
}

/// `tavLst` at progress `p`: linear (or discrete) between keyframes; a keyframe's `fmla` is
/// evaluated with `$` = the interpolated value.
fn keyframe_value<'v>(keys: &'v [Keyframe], p: f32, discrete: bool, vars: &Vars) -> (Option<f32>, Option<&'v str>) {
    let n = keys.len();
    let time = |i: usize| keys[i].time.unwrap_or(if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 });
    let mut i = 0;
    while i + 1 < n && time(i + 1) <= p {
        i += 1;
    }
    let text = str_of(&keys[i].value).filter(|s| eval(s, vars, None).is_none());
    let a = value_of(&keys[i].value, vars, None);
    let value = if discrete || i + 1 >= n {
        a
    } else {
        let b = value_of(&keys[i + 1].value, vars, None);
        let span = time(i + 1) - time(i);
        let f = if span > 0.0 { ((p - time(i)) / span).clamp(0.0, 1.0) } else { 1.0 };
        match (a, b) {
            (Some(a), Some(b)) => Some(a + (b - a) * f),
            (a, _) => a,
        }
    };
    let value = match (&keys[i].formula, value) {
        (Some(fmla), Some(v)) => eval(fmla, vars, Some(v)),
        _ => value,
    };
    (value, text)
}

/// Point at fraction `p` of the path's length, in slide fractions relative to the shape.
fn path_point(path: &[MotionSegment], p: f32) -> (f32, f32) {
    let mut points: Vec<((f32, f32), bool)> = Vec::new(); // (point, drawn-to)
    let mut cur = (0.0, 0.0);
    let mut start = cur;
    for seg in path {
        match *seg {
            MotionSegment::Move(x, y) => {
                cur = (x, y);
                start = cur;
                points.push((cur, false));
            }
            MotionSegment::Line(x, y) => {
                cur = (x, y);
                points.push((cur, true));
            }
            MotionSegment::Cubic(c1, c2, end) => {
                let p0 = cur;
                for k in 1..=16 {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    points.push(((w[0] * p0.0 + w[1] * c1.0 + w[2] * c2.0 + w[3] * end.0, w[0] * p0.1 + w[1] * c1.1 + w[2] * c2.1 + w[3] * end.1), true));
                }
                cur = end;
            }
            MotionSegment::Close => {
                cur = start;
                points.push((cur, true));
            }
        }
    }
    let Some(first) = points.first().map(|p| p.0) else { return (0.0, 0.0) };
    let length: f32 = points.windows(2).filter(|w| w[1].1).map(|w| dist(w[0].0, w[1].0)).sum();
    if length <= 0.0 {
        return points.last().map_or(first, |p| p.0);
    }
    let mut left = p.clamp(0.0, 1.0) * length;
    for w in points.windows(2).filter(|w| w[1].1) {
        let d = dist(w[0].0, w[1].0);
        if left <= d && d > 0.0 {
            let f = left / d;
            return (w[0].0.0 + (w[1].0.0 - w[0].0.0) * f, w[0].0.1 + (w[1].0.1 - w[0].0.1) * f);
        }
        left -= d;
    }
    points.last().map_or(first, |p| p.0)
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
}

/// Longest formula evaluated; real presets are a few dozen bytes.
const MAX_FORMULA_LEN: usize = 4096;
/// Deepest nesting of unary operators, powers and parentheses evaluated.
const MAX_FORMULA_DEPTH: u32 = 64;

/// Evaluates an animation formula (`0-#ppt_w/2`, `#ppt_x+sin(pi*$)*0.1`, …); `None` if it isn't
/// one, or is longer than [`MAX_FORMULA_LEN`] or nested deeper than [`MAX_FORMULA_DEPTH`].
fn eval(src: &str, vars: &Vars, dollar: Option<f32>) -> Option<f32> {
    if src.len() > MAX_FORMULA_LEN {
        return None;
    }
    let mut parser = Expr { s: src.as_bytes(), i: 0, depth: 0, vars, dollar };
    let v = parser.sum()?;
    parser.ws();
    (parser.i == parser.s.len()).then_some(v)
}

struct Expr<'s> {
    s: &'s [u8],
    i: usize,
    vars: &'s Vars,
    dollar: Option<f32>,
    depth: u32,
}

impl Expr<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let hit = self.s.get(self.i) == Some(&c);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn sum(&mut self) -> Option<f32> {
        let mut v = self.product()?;
        loop {
            if self.eat(b'+') {
                v += self.product()?;
            } else if self.eat(b'-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<f32> {
        let mut v = self.power()?;
        loop {
            if self.eat(b'*') {
                v *= self.power()?;
            } else if self.eat(b'/') {
                v /= self.power()?;
            } else if self.eat(b'%') {
                v %= self.power()?;
            } else {
                return Some(v);
            }
        }
    }

    fn power(&mut self) -> Option<f32> {
        let base = self.unary()?;
        if !self.eat(b'^') {
            return Some(base);
        }
        if self.depth >= MAX_FORMULA_DEPTH {
            return None;
        }
        self.depth += 1;
        let exp = self.power();
        self.depth -= 1;
        Some(base.powf(exp?))
    }

    /// Parentheses and function arguments recurse through here; prefix signs do too.
    fn unary(&mut self) -> Option<f32> {
        if self.depth >= MAX_FORMULA_DEPTH {
            return None;
        }
        self.depth += 1;
        let v = if self.eat(b'-') {
            self.unary().map(|v| -v)
        } else if self.eat(b'+') {
            self.unary()
        } else {
            self.atom()
        };
        self.depth -= 1;
        v
    }

    fn atom(&mut self) -> Option<f32> {
        self.ws();
        let c = *self.s.get(self.i)?;
        if c == b'(' {
            self.i += 1;
            let v = self.sum()?;
            return self.eat(b')').then_some(v);
        }
        if c == b'$' {
            self.i += 1;
            return self.dollar;
        }
        if c.is_ascii_digit() || c == b'.' {
            let start = self.i;
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                self.i += 1;
            }
            if self.s.get(self.i).is_some_and(|c| *c == b'e' || *c == b'E') {
                let save = self.i;
                self.i += 1;
                if self.s.get(self.i).is_some_and(|c| *c == b'-' || *c == b'+') {
                    self.i += 1;
                }
                if self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                    while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                        self.i += 1;
                    }
                } else {
                    self.i = save;
                }
            }
            return std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok();
        }
        let start = self.i;
        if c == b'#' {
            self.i += 1;
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        let v = self.vars;
        match name {
            "#ppt_x" => Some(v.x),
            "#ppt_y" => Some(v.y),
            "#ppt_w" => Some(v.w),
            "#ppt_h" => Some(v.h),
            "pi" => Some(std::f32::consts::PI),
            "e" => Some(std::f32::consts::E),
            "" => None,
            func => {
                if !self.eat(b'(') {
                    return None;
                }
                let mut args = vec![self.sum()?];
                while self.eat(b',') {
                    args.push(self.sum()?);
                }
                if !self.eat(b')') {
                    return None;
                }
                let a = args[0];
                Some(match (func, args.get(1)) {
                    ("abs", _) => a.abs(),
                    ("acos", _) => a.acos(),
                    ("asin", _) => a.asin(),
                    ("atan", _) => a.atan(),
                    ("ceil", _) => a.ceil(),
                    ("cos", _) => a.cos(),
                    ("deg", _) => a.to_degrees(),
                    ("exp", _) => a.exp(),
                    ("floor", _) => a.floor(),
                    ("ln", _) => a.ln(),
                    ("rad", _) => a.to_radians(),
                    ("sin", _) => a.sin(),
                    ("sqrt", _) => a.sqrt(),
                    ("tan", _) => a.tan(),
                    // `rand(x)`: deterministic midpoint so frames are reproducible.
                    ("rand", _) => a / 2.0,
                    ("max", Some(b)) => a.max(*b),
                    ("min", Some(b)) => a.min(*b),
                    _ => return None,
                })
            }
        }
    }
}

fn preset_name(class: PresetClass, id: Option<u32>) -> &'static str {
    let id = id.unwrap_or(0);
    match class {
        PresetClass::Entrance | PresetClass::Exit => {
            let appear = if class == PresetClass::Entrance { "Appear" } else { "Disappear" };
            match id {
                1 => appear,
                2 => "Fly",
                3 => "Blinds",
                4 => "Box",
                5 => "Checkerboard",
                6 => "Circle",
                7 => "Crawl",
                8 => "Diamond",
                9 => "Dissolve",
                10 => "Fade",
                11 => "Flash",
                12 => "Peek",
                13 => "Plus",
                14 => "Random bars",
                15 => "Spiral",
                16 => "Split",
                17 => "Stretch",
                18 => "Strips",
                19 => "Swivel",
                20 => "Wedge",
                21 => "Wheel",
                22 => "Wipe",
                23 => "Zoom",
                24 => "Random effect",
                25 => "Boomerang",
                26 => "Bounce",
                27 => "Colour typewriter",
                28 => "Credits",
                29 => "Ease",
                30 => "Float",
                31 => "Grow & turn",
                34 => "Light speed",
                35 => "Pinwheel",
                37 => "Rise",
                38 => "Swish",
                39 => "Thin line",
                40 => "Unfold",
                41 => "Whip",
                42 => "Float",
                43 => "Centre revolve",
                45 => "Fade swivel",
                47 => "Float down",
                48 => "Sling",
                49 => "Spinner",
                50 => "Compress",
                51 => "Zip",
                52 => "Arc",
                53 => "Zoom",
                54 => "Glide",
                55 => "Expand",
                56 => "Flip",
                58 => "Fold",
                _ => "Effect",
            }
        }
        PresetClass::Emphasis => match id {
            1 => "Fill colour",
            2 => "Font change",
            3 => "Font colour",
            4 => "Font size",
            5 => "Font style",
            6 => "Grow/shrink",
            7 => "Line colour",
            8 => "Spin",
            9 => "Transparency",
            10 => "Bold flash",
            14 => "Blast",
            15 => "Bold reveal",
            16 => "Brush on colour",
            18 => "Brush on underline",
            19 => "Colour blend",
            20 => "Colour wave",
            21 | 22 => "Complementary colour",
            23 => "Contrasting colour",
            24 => "Darken",
            25 => "Desaturate",
            26 => "Flash bulb",
            27 => "Flicker",
            28 => "Grow with colour",
            30 => "Lighten",
            31 => "Style emphasis",
            32 => "Teeter",
            33 => "Vertical grow",
            34 => "Wave",
            35 => "Blink",
            36 => "Shimmer",
            _ => "Emphasis",
        },
        PresetClass::Path => "Motion path",
        PresetClass::Verb => "Verb",
        PresetClass::MediaCall => "Play media",
    }
}

/// `p:transition` → the viewer's [`Transition`], plus a note when the effect is shown as another kind.
pub(crate) fn transition(t: &SlideTransition) -> (Transition, Option<String>) {
    let effect = t.effect.as_deref();
    let (kind, exact) = match effect {
        None | Some("cut") => (TransitionKind::Cut, true),
        Some("fade") => (TransitionKind::Fade, true),
        Some("push") => (TransitionKind::Push, true),
        Some("wipe") => (TransitionKind::Wipe, true),
        Some("cover") => (TransitionKind::Cover, true),
        Some("pull") => (TransitionKind::Uncover, true),
        Some("split") => (TransitionKind::Split, true),
        Some("zoom") => (TransitionKind::Zoom, true),
        Some("morph") => (TransitionKind::Fade, true),
        Some("pan" | "conveyor") => (TransitionKind::Push, false),
        Some("reveal") => (TransitionKind::Uncover, false),
        Some("warp" | "flythrough" | "newsflash") => (TransitionKind::Zoom, false),
        Some(_) => (TransitionKind::Fade, false),
    };
    let direction = match kind {
        TransitionKind::Push | TransitionKind::Wipe | TransitionKind::Cover | TransitionKind::Uncover => {
            let dir = t.direction.as_deref().unwrap_or("l");
            let (x, y): (f32, f32) = match dir {
                "r" => (1.0, 0.0),
                "u" => (0.0, -1.0),
                "d" => (0.0, 1.0),
                "lu" => (-1.0, -1.0),
                "ru" => (1.0, -1.0),
                "ld" => (-1.0, 1.0),
                "rd" => (1.0, 1.0),
                _ => (-1.0, 0.0),
            };
            let len = (x * x + y * y).sqrt();
            (x / len, y / len)
        }
        _ => (0.0, 0.0),
    };
    let note = (!exact).then(|| format!("transition \"{}\" is shown as {}", effect.unwrap_or_default(), format!("{kind:?}").to_lowercase()));
    (Transition { kind, duration_ms: if kind == TransitionKind::Cut { 0 } else { t.duration_ms }, direction }, note)
}

#[cfg(test)]
mod tests {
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
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use crate::docs::pptx::PptxDoc;
    use crate::docs::pptx::theme::{ClrMap, Colors, Theme};
    use crate::docs::pptx::{timing, xml};

    fn fixture() -> PptxDoc {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pptx/animations.pptx");
        PptxDoc::parse(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Slide 1 of the fixture with `seqs` (whole `p:seq` elements) as the timing root's children.
    fn with_seqs(doc: &PptxDoc, seqs: &str) -> SlideModel {
        let src = format!(r#"<p:timing xmlns:p="p"><p:tnLst><p:par><p:cTn id="1" dur="indefinite" nodeType="tmRoot"><p:childTnLst>{seqs}</p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#);
        let n = xml::parse(&src).unwrap();
        let n = if n.name.is_empty() { n.children.into_iter().next().unwrap() } else { n };
        let (theme, map) = (Theme::default(), ClrMap::default());
        let mut slide = doc.model().slides[0].clone();
        slide.timing = Some(timing::parse_timing(&n, Colors { theme: &theme, map: &map, placeholder: None }));
        slide
    }

    fn appear(spid: u32) -> String {
        format!(
            r#"<p:par><p:cTn presetID="1" presetClass="entr" nodeType="clickEffect" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:set><p:cBhvr><p:cTn dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set></p:childTnLst></p:cTn></p:par>"#
        )
    }

    fn main_seq(pars: &str) -> String {
        format!(r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{pars}</p:childTnLst></p:cTn></p:seq>"#)
    }

    fn interactive_seq(trigger: u32, spid: u32) -> String {
        format!(
            r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="30" restart="whenNotActive" fill="hold" evtFilter="cancelBubble" nodeType="interactiveSeq"><p:stCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="{trigger}"/></p:tgtEl></p:cond></p:stCondLst><p:endSync evt="end" delay="0"><p:rtn val="all"/></p:endSync><p:childTnLst><p:par><p:cTn id="31" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn><p:nextCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="{trigger}"/></p:tgtEl></p:cond></p:nextCondLst></p:seq>"#,
            appear(spid)
        )
    }

    #[test]
    fn with_previous_first_effect_makes_an_auto_step() {
        let doc = fixture();
        // PowerPoint's form when the slide's first effect is With/After Previous.
        let par = format!(
            r#"<p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/><p:cond evt="onBegin" delay="0"><p:tn val="2"/></p:cond></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#,
            appear(3)
        );
        let slide = with_seqs(&doc, &main_seq(&par));
        let anim = SlideAnimation::new(doc.model(), &slide);
        let steps = anim.steps();
        assert_eq!(steps.len(), 1);
        assert!(steps[0].auto);
    }

    #[test]
    fn trigger_effects_stay_visible_and_are_reported() {
        let doc = fixture();
        let model = doc.model();
        let trigger = SlideAnimation::new(model, &model.slides[0]).name(4);
        let expected = format!("Appear in {} on click of {trigger} (not animated)", SlideAnimation::new(model, &model.slides[0]).name(3));

        let both = with_seqs(&doc, &(main_seq(&format!(r#"<p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#, appear(5))) + &interactive_seq(4, 3)));
        let anim = SlideAnimation::new(model, &both);
        let steps = anim.steps();
        assert_eq!(steps.len(), 1);
        assert!(steps[0].summary.contains(&expected), "{:?}", steps[0].summary);
        assert!(anim.notices().is_empty());
        assert!(anim.frame(0, 0).shape(3).visible);

        let only = with_seqs(&doc, &interactive_seq(4, 3));
        let anim = SlideAnimation::new(model, &only);
        assert!(anim.steps().is_empty());
        assert_eq!(anim.notices(), [expected]);
        assert!(anim.frame(0, 0).shape(3).visible);
    }

    #[test]
    fn hostile_formulas_are_rejected_without_overflowing() {
        let vars = Vars { x: 0.5, y: 0.5, w: 0.1, h: 0.1 };
        assert_eq!(eval("(1+2)*-3", &vars, None), Some(-9.0));
        let parens = format!("{}1{}", "(".repeat(2000), ")".repeat(2000));
        assert_eq!(eval(&parens, &vars, None), None);
        assert_eq!(eval(&"-".repeat(4000), &vars, None), None);
        assert_eq!(eval(&format!("{}2", "2^".repeat(1500)), &vars, None), None);
        assert_eq!(eval(&format!("1{}", "+1".repeat(3000)), &vars, None), None);
        assert_eq!(eval(&format!("{}1{}", "(".repeat(64), ")".repeat(64)), &vars, None), None);
        assert_eq!(eval(&format!("{}1{}", "(".repeat(30), ")".repeat(30)), &vars, None), Some(1.0));
    }
}
