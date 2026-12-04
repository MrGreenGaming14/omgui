//! A small owned XML tree for the presentation parts: master and layout trees are kept around for
//! inheritance, so the parser works on owned nodes instead of streaming events.

use crate::docs::ooxml::{XmlResult, xml_reader};
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

/// Markup-compatibility prefixes whose `mc:Choice` branches this model understands.
const SUPPORTED_CHOICES: &[&str] = &["p14", "p15", "p159", "p16", "a15", "a16", "asvg"];

/// Name of the synthetic element left where an `mc:Choice` was skipped; `requires` holds its prefixes.
pub(crate) const UNSUPPORTED: &str = "_unsupported";

/// Deepest element nesting `parse` accepts. Real slide parts stay well under 100 levels; the cap keeps
/// every recursive walk over a [`Node`] tree (including its default recursive drop) within a few hundred frames.
pub(crate) const MAX_DEPTH: usize = 512;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Node {
    /// Local name (`sp` for `p:sp`).
    pub name: String,
    /// Attributes keyed by their qualified name as written (`r:id`, `type`).
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// Concatenated character data directly inside this element.
    pub text: String,
}

impl Node {
    /// Unprefixed attribute `name`.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// Prefixed attribute with local name `local` (`r:id`, `r:embed`, whatever the prefix).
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

    /// Boolean attribute (`1`/`true`/`on`).
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| matches!(v, "1" | "true" | "on"))
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Follows a chain of child names.
    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }

    /// Depth-first search for the first descendant called `name`.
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

/// Parses `xml` into its root element, resolving `mc:AlternateContent` to the first understood branch.
pub(crate) fn parse(xml: &str) -> XmlResult<Node> {
    let mut reader = xml_reader(xml);
    let mut stack = vec![Node::default()];
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                // `stack[0]` is the synthetic document node, so `stack.len()` is the new element's depth.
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
mod tests {
    use super::*;

    #[test]
    fn alternate_content_picks_understood_branches_and_marks_skipped_ones() {
        let root = parse(concat!(
            r#"<r xmlns:mc="m" xmlns:r="rel"><mc:AlternateContent><mc:Choice Requires="am3d"><x/></mc:Choice><mc:Fallback><y r:id="rId1" id="5">a &amp; &#66;</y></mc:Fallback></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="p14"><z/></mc:Choice><mc:Fallback><y/></mc:Fallback></mc:AlternateContent></r>"#
        ))
        .unwrap();
        let names: Vec<_> = root.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, [UNSUPPORTED, "y", "z"]);
        let y = &root.children[1];
        assert_eq!((y.attr("id"), y.rel_attr("id"), y.text.as_str()), (Some("5"), Some("rId1"), "a & B"));
        assert!(parse("<a><b></a>").is_err());
    }

    #[test]
    fn nesting_is_capped_at_max_depth() {
        let nested = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
        // At the cap the tree parses, walks and drops without overflowing the test thread's stack.
        let root = parse(&nested(MAX_DEPTH)).unwrap();
        let mut all = Vec::new();
        root.descendants("a", &mut all);
        assert_eq!(all.len(), MAX_DEPTH - 1);
        assert!(root.find("missing").is_none());
        drop(root);
        let error = parse(&nested(MAX_DEPTH + 1)).unwrap_err();
        assert!(error.contains("nested deeper"), "{error}");
        assert!(parse(&nested(1_000_000)).is_err());
    }
}
