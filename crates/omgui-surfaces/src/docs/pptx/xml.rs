use crate::docs::ooxml::{XmlResult, xml_reader};
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

const SUPPORTED_CHOICES: &[&str] = &["p14", "p15", "p159", "p16", "a15", "a16", "asvg"];

pub(crate) const UNSUPPORTED: &str = "_unsupported";

pub(crate) const MAX_DEPTH: usize = 512;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn rel_attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.split_once(':').is_some_and(|(_, l)| l == local))
            .map(|(_, v)| v.as_str())
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn num(&self, name: &str) -> Option<f64> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| matches!(v, "1" | "true" | "on"))
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }

    pub fn find(&self, name: &str) -> Option<&Node> {
        self.children.iter().find_map(|c| if c.name == name { Some(c) } else { c.find(name) })
    }

    pub fn descendants<'a>(&'a self, name: &'a str, out: &mut Vec<&'a Node>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.descendants(name, out);
        }
    }
}

fn element(e: &BytesStart<'_>) -> XmlResult<Node> {
    let qname = e.name();
    let full: &str = qname.into_inner();
    let name = full.rsplit(':').next().unwrap_or(full).to_owned();
    let mut attrs = Vec::new();
    for attr in e.attributes().with_checks(false) {
        let attr = attr.map_err(|err| err.to_string())?;
        let key = attr.key.into_inner().to_owned();
        let value = attr.normalized_value(XmlVersion::Implicit1_0).map_err(|err| err.to_string())?.into_owned();
        attrs.push((key, value));
    }
    Ok(Node { name, attrs, children: Vec::new(), text: String::new() })
}

fn adopt(parent: &mut Node, node: Node) {
    if node.name != "AlternateContent" {
        parent.children.push(node);
        return;
    }
    let mut skipped = Vec::new();
    let mut chosen = None;
    for branch in node.children {
        match branch.name.as_str() {
            "Choice" => {
                let requires = branch.attr("Requires").unwrap_or_default().to_owned();
                if chosen.is_none() && requires.split_whitespace().all(|p| SUPPORTED_CHOICES.contains(&p)) {
                    chosen = Some(branch.children);
                } else if chosen.is_none() {
                    skipped.push(requires);
                }
            }
            "Fallback" if chosen.is_none() => chosen = Some(branch.children),
            _ => {}
        }
    }
    for requires in skipped {
        parent.children.push(Node {
            name: UNSUPPORTED.to_owned(),
            attrs: vec![("requires".to_owned(), requires)],
            ..Node::default()
        });
    }
    for child in chosen.unwrap_or_default() {
        adopt(parent, child);
    }
}

pub(crate) fn parse(xml: &str) -> XmlResult<Node> {
    let mut reader = xml_reader(xml);
    let mut stack = vec![Node::default()];
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH {
                    return Err(format!("XML nested deeper than {MAX_DEPTH} elements"));
                }
                stack.push(element(&e)?);
            }
            Event::Empty(e) => {
                let node = element(&e)?;
                adopt(stack.last_mut().ok_or("unbalanced XML")?, node);
            }
            Event::End(_) => {
                let node = stack.pop().ok_or("unbalanced XML")?;
                adopt(stack.last_mut().ok_or("unbalanced end tag")?, node);
            }
            Event::Text(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref().map_err(|e| e.to_string())? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_predefined_entity(&r)
                        .ok_or_else(|| format!("unknown entity &{};", &*r))?
                        .to_owned(),
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&resolved);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut document = stack.pop().filter(|_| stack.is_empty()).ok_or("unclosed element at end of XML")?;
    document.children.pop().ok_or_else(|| "no root element".to_owned())
}

#[cfg(test)]
mod tests;
