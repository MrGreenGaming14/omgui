use omgui_util::error::{Errc, Error, Result};
use quick_xml::Reader;
use quick_xml::escape::{resolve_html5_entity, unescape_with};
use quick_xml::events::{BytesStart, Event};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const SKIP_INPUT: &[&str] = &["button", "submit", "reset", "image", "file", "hidden"];
const TEXT_TAGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6", "legend", "p", "li", "pre", "label", "textarea", "option"];

#[derive(Clone, Debug, Default)]
pub struct ParsedForm {
    pub title: Option<String>,
    pub body: String,
    pub schema: String,
    choices: Vec<Choice>,
}

#[derive(Clone, Debug)]
struct Choice { name: String, label: String, multi: bool, select: bool, required: bool, total: usize, has_other: bool, opts: Vec<(String, String, bool)> }

impl Choice {
    fn is_array(&self) -> bool { self.multi && self.total > 1 }
    fn is_other(&self) -> bool { !self.select && self.total >= 2 && !self.has_other }
}

#[derive(Clone)]
enum Target { Prop(String), Select(usize), Opt(usize, Option<usize>) }

pub fn parse(html: &str) -> ParsedForm {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    let (mut title, mut body, mut legend, mut caption) = (None::<String>, Vec::<String>::new(), String::new(), String::new());
    let (mut props, mut required, mut choices) = (Map::new(), Vec::<Value>::new(), Vec::<Choice>::new());
    let (mut groups, mut for_labels, mut by_id) = (HashMap::<String, usize>::new(), HashMap::<String, String>::new(), HashMap::<String, Target>::new());
    let (mut buf, mut text, mut stack) = (Vec::new(), String::new(), Vec::<(String, usize)>::new());
    let (mut label_for, mut label_target, mut in_select, mut in_textarea) = (None::<String>, None::<Target>, None::<usize>, None::<String>);
    let mut opt_meta: Option<(Option<String>, bool, bool)> = None;

    let decode = |s: &str, out: &mut String| out.push_str(&unescape_with(s, resolve_html5_entity).unwrap_or(std::borrow::Cow::Borrowed(s)));
    let add_input = |a: &HashMap<String, String>, props: &mut Map<String, Value>, choices: &mut Vec<Choice>, groups: &mut HashMap<String, usize>, required: &mut Vec<Value>, caption: &mut String, legend: &str, for_labels: &HashMap<String, String>, by_id: &mut HashMap<String, Target>, label_target: &mut Option<Target>| {
        let ty = a.get("type").map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "text".into());
        if SKIP_INPUT.contains(&ty.as_str()) { return; }
        let Some(name) = non_empty(a.get("name")) else { return };
        let id_label = a.get("id").and_then(|id| for_labels.get(id)).cloned();
        let target = if ty == "radio" || ty == "checkbox" {
            let multi = ty == "checkbox";
            let ci = *groups.entry(name.clone()).or_insert_with(|| {
                let lbl = if !caption.is_empty() { std::mem::take(caption) } else { legend.to_owned() };
                props.insert(name.clone(), Value::Null);
                choices.push(Choice { name: name.clone(), label: lbl, multi, select: false, required: false, total: 0, has_other: false, opts: Vec::new() });
                choices.len() - 1
            });
            caption.clear();
            let c = &mut choices[ci];
            c.multi |= multi;
            c.required |= a.contains_key("required");
            let val = a.get("value").cloned().unwrap_or_else(|| "on".into());
            let lbl = id_label.unwrap_or_default();
            let oi = push_opt(c, val, lbl, a.contains_key("checked"), a.contains_key("disabled"));
            Target::Opt(ci, oi)
        } else {
            let lbl = id_label.or_else(|| (!caption.is_empty()).then(|| std::mem::take(caption))).unwrap_or_else(|| name.clone());
            caption.clear();
            if a.contains_key("required") { required.push(Value::String(name.clone())); }
            props.insert(name.clone(), text_prop(&ty, &lbl, a));
            Target::Prop(name)
        };
        if let Some(id) = a.get("id") { by_id.insert(id.clone(), target.clone()); }
        *label_target = Some(target);
    };
    let flush_opt = |in_select: Option<usize>, opt_meta: &mut Option<(Option<String>, bool, bool)>, stack: &mut Vec<(String, usize)>, text: &mut String, choices: &mut [Choice]| {
        if let (Some(ci), Some((val, sel, dis))) = (in_select, opt_meta.take())
            && let Some(p) = stack.iter().rposition(|(t, _)| t == "option")
        {
            let (_, s) = stack.remove(p);
            let lbl = collapse(&text.split_off(s));
            push_opt(&mut choices[ci], val.unwrap_or_else(|| lbl.clone()), lbl, sel, dis);
        }
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let (tag, a) = (e.name().as_ref().to_ascii_lowercase(), attrs(&e));
                if matches!(tag.as_str(), "option" | "optgroup") { flush_opt(in_select, &mut opt_meta, &mut stack, &mut text, &mut choices); }
                if TEXT_TAGS.contains(&tag.as_str()) { stack.push((tag.clone(), text.len())); }
                match tag.as_str() {
                    "label" => { label_for = a.get("for").cloned(); label_target = None; }
                    "input" => add_input(&a, &mut props, &mut choices, &mut groups, &mut required, &mut caption, &legend, &for_labels, &mut by_id, &mut label_target),
                    "textarea" => if let Some(name) = non_empty(a.get("name")) {
                        let lbl = a.get("id").and_then(|id| for_labels.get(id)).cloned().or_else(|| (!caption.is_empty()).then(|| std::mem::take(&mut caption))).unwrap_or_else(|| name.clone());
                        caption.clear();
                        if a.contains_key("required") { required.push(Value::String(name.clone())); }
                        props.insert(name.clone(), text_prop("textarea", &lbl, &a));
                        let target = Target::Prop(name.clone());
                        if let Some(id) = a.get("id") { by_id.insert(id.clone(), target.clone()); }
                        label_target = Some(target);
                        in_textarea = Some(name);
                    },
                    "select" => if let Some(name) = non_empty(a.get("name")) {
                        let ci = *groups.entry(name.clone()).or_insert_with(|| {
                            let lbl = a.get("id").and_then(|id| for_labels.get(id)).cloned().or_else(|| (!caption.is_empty()).then(|| std::mem::take(&mut caption))).or_else(|| (!legend.is_empty()).then(|| legend.clone())).unwrap_or_default();
                            props.insert(name.clone(), Value::Null);
                            choices.push(Choice { name, label: lbl, multi: a.contains_key("multiple"), select: true, required: a.contains_key("required"), total: 0, has_other: false, opts: Vec::new() });
                            choices.len() - 1
                        });
                        caption.clear();
                        choices[ci].multi |= a.contains_key("multiple");
                        choices[ci].required |= a.contains_key("required");
                        let target = Target::Select(ci);
                        if let Some(id) = a.get("id") { by_id.insert(id.clone(), target.clone()); }
                        label_target = Some(target);
                        in_select = Some(ci);
                    },
                    "option" if in_select.is_some() => opt_meta = Some((a.get("value").cloned(), a.contains_key("selected"), a.contains_key("disabled"))),
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let (tag, a) = (e.name().as_ref().to_ascii_lowercase(), attrs(&e));
                if tag == "input" {
                    add_input(&a, &mut props, &mut choices, &mut groups, &mut required, &mut caption, &legend, &for_labels, &mut by_id, &mut label_target);
                } else if tag == "option" && let Some(ci) = in_select {
                    flush_opt(in_select, &mut opt_meta, &mut stack, &mut text, &mut choices);
                    let val = a.get("value").cloned().unwrap_or_default();
                    push_opt(&mut choices[ci], val.clone(), val, a.contains_key("selected"), a.contains_key("disabled"));
                }
            }
            Ok(Event::Text(e)) if !stack.is_empty() => decode(e.as_ref(), &mut text),
            Ok(Event::GeneralRef(e)) if !stack.is_empty() => decode(&format!("&{};", e.as_ref()), &mut text),
            Ok(Event::End(e)) => {
                let tag = e.name().as_ref().to_ascii_lowercase();
                if tag == "fieldset" { legend.clear(); caption.clear(); }
                if matches!(tag.as_str(), "option" | "optgroup" | "select") { flush_opt(in_select, &mut opt_meta, &mut stack, &mut text, &mut choices); }
                if tag == "select" { in_select = None; }
                let raw = stack.iter().rposition(|(t, _)| t == &tag).map(|p| { let (_, s) = stack.remove(p); text.split_off(s) });
                if let Some(raw) = raw {
                    match tag.as_str() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "legend" => {
                            let t = collapse(&raw);
                            if !t.is_empty() {
                                if title.is_none() { title = Some(t.clone()); }
                                body.push(t.clone());
                                if tag == "legend" { legend = t; }
                                caption.clear();
                            }
                        }
                        "p" => { let t = collapse(&raw); if !t.is_empty() { body.push(t.clone()); caption = t; } }
                        "li" => { let t = collapse(&raw); if !t.is_empty() { body.push(format!("- {t}")); caption.clear(); } }
                        "pre" => { let t = raw.trim(); if !t.is_empty() { body.push(t.to_owned()); caption.clear(); } }
                        "textarea" => if let Some(name) = in_textarea.take() && !raw.is_empty() && let Some(Value::Object(p)) = props.get_mut(&name) { p.insert("default".into(), json!(raw)); },
                        "label" => {
                            let t = collapse(&raw);
                            let target = match label_for.take() {
                                Some(id) => by_id.get(&id).cloned().or_else(|| { if !t.is_empty() { for_labels.insert(id, t.clone()); } None }),
                                None => label_target.take(),
                            };
                            if !t.is_empty() && let Some(target) = target { apply_label(target, t, &mut props, &mut choices); }
                            label_target = None;
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let mut properties = Map::new();
    for (k, v) in props {
        if !v.is_null() { properties.insert(k, v); continue; }
        let Some(&ci) = groups.get(&k) else { continue };
        let c = &mut choices[ci];
        if !c.multi && c.select && !c.opts.iter().any(|o| o.2) && let Some(first) = c.opts.first_mut() { first.2 = true; }
        if c.required && !c.is_other() { required.push(Value::String(c.name.clone())); }
        let label = if !c.label.is_empty() { c.label.clone() } else if c.total == 1 { c.opts.first().filter(|o| !o.1.is_empty()).map_or(c.name.clone(), |o| o.1.clone()) } else { c.name.clone() };
        let entries: Vec<Value> = c.opts.iter().map(|(v, l, _)| json!({"const": v, "title": if l.is_empty() { v } else { l }})).collect();
        let checked: Vec<Value> = c.opts.iter().filter(|o| o.2).map(|o| Value::String(o.0.clone())).collect();
        let mut prop = Map::new();
        if c.is_array() {
            prop.insert("type".into(), json!("array"));
            prop.insert("title".into(), json!(label));
            prop.insert("items".into(), json!({"anyOf": entries}));
            if !checked.is_empty() { prop.insert("default".into(), Value::Array(checked)); }
        } else if c.multi {
            prop.insert("type".into(), json!("boolean"));
            prop.insert("title".into(), json!(label));
            prop.insert("default".into(), json!(!checked.is_empty()));
        } else {
            prop.insert("type".into(), json!("string"));
            prop.insert("title".into(), json!(label));
            prop.insert("oneOf".into(), Value::Array(entries));
            if let Some(first) = checked.into_iter().next() { prop.insert("default".into(), first); }
        }
        properties.insert(c.name.clone(), Value::Object(prop));
        if c.is_other() { properties.insert(format!("{}__other", c.name), json!({"type": "string", "title": format!("{label} (other)")})); }
    }
    let mut root = Map::new();
    root.insert("type".into(), json!("object"));
    root.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() { root.insert("required".into(), Value::Array(required)); }
    ParsedForm { title, body: body.join("\n\n"), schema: Value::Object(root).to_string(), choices }
}

impl ParsedForm {
    pub fn reply(&self, values: &[String]) -> Result<Option<Map<String, Value>>> {
        let Some(raw) = values.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else { return Ok(None) };
        let mut data = match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => map,
            _ => return Err(Error::new(Errc::InvalidArgument, "form answer must be a JSON object")),
        };
        for c in &self.choices {
            if c.multi && !c.is_array() && let Some(Value::Bool(on)) = data.get(&c.name).cloned() {
                if on { data.insert(c.name.clone(), Value::String(c.opts.first().map_or("on", |o| o.0.as_str()).to_owned())); } else { data.remove(&c.name); }
            }
            if c.is_other() && let Some(Value::String(text)) = data.remove(&format!("{}__other", c.name)) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if c.is_array() {
                        if let Value::Array(list) = data.entry(c.name.clone()).or_insert_with(|| Value::Array(Vec::new())) { list.push(Value::String(trimmed.to_owned())); }
                    } else {
                        data.insert(c.name.clone(), Value::String(trimmed.to_owned()));
                    }
                }
            }
        }
        Ok(Some(data))
    }
}

fn push_opt(c: &mut Choice, value: String, label: String, checked: bool, disabled: bool) -> Option<usize> {
    c.total += 1;
    c.has_other |= starts_with_other(&label);
    if disabled { return None; }
    c.opts.push((value, label, checked));
    Some(c.opts.len() - 1)
}

fn apply_label(target: Target, t: String, props: &mut Map<String, Value>, choices: &mut [Choice]) {
    match target {
        Target::Prop(name) => if let Some(Value::Object(p)) = props.get_mut(&name) && p.get("title") == Some(&json!(name)) { p.insert("title".into(), json!(t)); },
        Target::Select(ci) => if choices[ci].label.is_empty() { choices[ci].label = t; },
        Target::Opt(ci, Some(oi)) => if choices[ci].opts[oi].1.is_empty() { choices[ci].has_other |= starts_with_other(&t); choices[ci].opts[oi].1 = t; },
        Target::Opt(ci, None) => choices[ci].has_other |= starts_with_other(&t),
    }
}

fn text_prop(ty: &str, label: &str, a: &HashMap<String, String>) -> Value {
    let numeric = ty == "number" || ty == "range";
    let mut prop = Map::new();
    prop.insert("type".into(), json!(if numeric { "number" } else { "string" }));
    prop.insert("title".into(), json!(label));
    if let Some(ph) = non_empty(a.get("placeholder")) { prop.insert("description".into(), json!(ph)); }
    if let Some(val) = a.get("value").filter(|v| !v.is_empty()) {
        let def = if numeric { val.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| json!(val)) } else { json!(val) };
        prop.insert("default".into(), def);
    }
    Value::Object(prop)
}

fn attrs(e: &BytesStart<'_>) -> HashMap<String, String> {
    e.html_attributes().flatten().map(|a| {
        let k = a.key.as_ref().to_ascii_lowercase();
        let v = unescape_with(a.value.as_ref(), resolve_html5_entity).map(std::borrow::Cow::into_owned).unwrap_or_else(|_| a.value.into_owned());
        (k, v)
    }).collect()
}

fn non_empty(v: Option<&String>) -> Option<String> { v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) }
fn collapse(s: &str) -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") }
fn starts_with_other(s: &str) -> bool {
    let t = s.trim_start();
    t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("other")) && !t.as_bytes().get(5).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_form_schema_and_reply() {
        let html = r#"<form><fieldset><legend>Deploy</legend><p>Which tier?</p><label>Env<select name="env" required><option value="dev" disabled>Dev</option><option value="stage">Stage &amp; QA</option><option value="prod">Prod</option></select></label><input type="radio" name="tier" value="s" id="t1"><label for="t1">Small</label><input type="radio" name="tier" value="l" id="t2"><label for="t2">Large</label><label><input type="checkbox" name="dry" value="yes" checked>Dry run</label><label>Notes<textarea name="notes">hi</textarea></label></fieldset></form>"#;
        let parsed = parse(html);
        assert_eq!(parsed.title.as_deref(), Some("Deploy"));
        assert!(parsed.body.contains("Deploy") && parsed.body.contains("Which tier?"));
        let schema: Value = serde_json::from_str(&parsed.schema).unwrap();
        let keys: Vec<&str> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["env", "tier", "tier__other", "dry", "notes"]);
        assert_eq!(schema["properties"]["env"]["oneOf"][0], json!({"const": "stage", "title": "Stage & QA"}));
        assert_eq!(schema["properties"]["env"]["default"], "stage");
        assert_eq!(schema["properties"]["tier"]["title"], "Deploy");
        assert_eq!(schema["properties"]["dry"]["type"], "boolean");
        assert_eq!(schema["properties"]["notes"]["default"], "hi");
        let reply = parsed.reply(&[json!({"env": "stage", "tier__other": "xl", "dry": true}).to_string()]).unwrap().unwrap();
        assert_eq!(reply["tier"], "xl");
        assert_eq!(reply["dry"], "yes");
        assert!(!reply.contains_key("tier__other"));
    }

    #[test]
    fn html_form_edge_cases() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (r#"<form><input type="radio" name="lang" value="ja" id="a"><label for="a">日本</label><input type="radio" name="lang" value="en" id="b"><label for="b">English</label></form>"#, &["lang", "lang__other"], &["ja", "en"]),
            (r#"<form><select name="s"><option>A<option>B</select></form>"#, &["s"], &["A", "B"]),
            (r#"<form><select name="x"><option>1</select><select name="x"><option>2</select><select name="y"><option>3</select></form>"#, &["x", "y"], &["1", "2"]),
        ];
        for (html, keys, first_opts) in cases {
            let schema: Value = serde_json::from_str(&parse(html).schema).unwrap();
            let got_keys: Vec<&str> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(got_keys, *keys);
            let got_opts: Vec<&str> = schema["properties"][keys[0]]["oneOf"].as_array().unwrap().iter().map(|o| o["const"].as_str().unwrap()).collect();
            assert_eq!(got_opts, *first_opts);
        }
    }
}
