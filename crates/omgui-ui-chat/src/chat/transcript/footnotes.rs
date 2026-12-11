use pulldown_cmark::{Event, Options, Parser, RefDefs, Tag, TagEnd};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use unicase::UniCase;

pub(super) const LINK_PREFIX: &str = "omgui-footnote:";

pub(super) struct Footnotes {
    pub body: String,
    pub notes: Vec<String>,
    pub reference_preamble: String,
}

const OPTIONS: Options = Options::ENABLE_FOOTNOTES
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_MATH)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
    .union(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS);

pub(super) fn rewrite(source: &str) -> Option<Footnotes> {
    if !source.contains("[^") {
        return None;
    }

    let mut labels = HashMap::new();
    let mut definitions: Vec<Definition<'_>> = Vec::new();
    let mut references = Vec::new();
    let mut body = Vec::new();
    let mut scopes: Vec<Option<usize>> = Vec::new();
    let mut containers = Vec::new();
    let mut events = Parser::new_ext(source, OPTIONS).into_offset_iter();
    for (event, range) in events.by_ref() {
        let owner = scopes.last().copied().flatten();
        let floor = owner.map_or(0, |index| definitions[index].content.start);
        let edits = if let Some(index) = owner {
            Some(&mut definitions[index].edits)
        } else if scopes.is_empty() {
            Some(&mut body)
        } else {
            None // The first definition wins; content in duplicates is never displayed.
        };
        match event {
            Event::Start(Tag::FootnoteDefinition(label)) => {
                if let Some(edits) = edits {
                    edits.push(removal(source, &range, &containers, floor));
                }
                let index = definitions.len();
                let slot = labels.entry(UniCase::new(label)).or_insert(index);
                let scope = (*slot == index).then_some(index);
                scopes.push(scope);
                if scope.is_some() {
                    definitions.push(Definition::new(source, range, &containers));
                }
                containers.push(Container::Indent(4));
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                scopes.pop();
                containers.pop();
            }
            Event::Start(Tag::BlockQuote(_)) => containers.push(Container::Quote),
            Event::Start(Tag::Item) => {
                containers.push(Container::Indent(item_indent(source, range.start)));
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::Item) => {
                containers.pop();
            }
            Event::FootnoteReference(label) => {
                if let Some(edits) = edits {
                    let reference = references.len();
                    references.push(label);
                    // A footnote can follow a literal `!`, but the rewritten link
                    // would otherwise turn that combination into an image.
                    let escape_bang = source[..range.start].strip_suffix('!').is_some_and(|prefix| {
                        prefix.bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 0
                    });
                    edits.push(Edit {
                        range: range.start - escape_bang as usize..range.end,
                        replacement: Replacement::Link { reference, escape_bang },
                    });
                }
            }
            _ => {}
        }
    }
    if definitions.is_empty() {
        return None;
    }

    let mut order = Vec::with_capacity(definitions.len());
    let numbers: Vec<_> = references.into_iter().map(|label| {
        let &index = labels.get(&UniCase::new(label))?;
        let number = &mut definitions[index].number;
        if *number == 0 {
            order.push(index);
            *number = order.len();
        }
        Some(*number)
    }).collect();
    order.extend(definitions.iter().enumerate().filter_map(|(index, definition)| {
        (definition.number == 0).then_some(index)
    }));

    let mut output = Output::new(source, &body, &numbers, source.len());
    output.append(0..source.len(), 0);
    let notes = order.into_iter().map(|index| definitions[index].render(source, &numbers)).collect();
    let reference_preamble = reference_preamble(events.reference_definitions());
    Some(Footnotes { body: output.text, notes, reference_preamble })
}

// Iced parses each section separately. Give each parser the original reply's
// winning definitions before the section, where even an open fence can't hide them.
fn reference_preamble(definitions: &RefDefs<'_>) -> String {
    let mut preamble = String::new();
    for (label, definition) in definitions.iter() {
        let _ = write!(preamble, "[{label}]: <");
        write_reference_value(&mut preamble, &definition.dest);
        preamble.push('>');
        if let Some(title) = &definition.title {
            preamble.push_str(" \"");
            write_reference_value(&mut preamble, title);
            preamble.push('"');
        }
        preamble.push('\n');
    }
    if !preamble.is_empty() {
        preamble.push('\n');
    }
    preamble
}

fn write_reference_value(output: &mut String, value: &str) {
    // pulldown-cmark has already decoded escapes and entities in these values.
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '\r' => output.push_str("&#13;"),
            '\n' => output.push_str("&#10;"),
            '\\' | '<' | '>' | '"' => {
                output.push('\\');
                output.push(ch);
            }
            _ => output.push(ch),
        }
    }
}

struct Definition<'a> {
    content: Range<usize>,
    first_line_end: usize,
    containers: Vec<Container>,
    edits: Vec<Edit<'a>>,
    number: usize,
}

impl<'a> Definition<'a> {
    fn new(source: &str, range: Range<usize>, containers: &[Container]) -> Self {
        let first = line(&source[range.clone()]);
        let mut bytes = first.bytes().enumerate().skip(2);
        let marker_end = loop {
            match bytes.next() {
                Some((_, b'\\')) => { bytes.next(); }
                Some((offset, b']')) => break offset + 2, // Include the colon.
                Some(_) => {}
                None => unreachable!("footnote event without a definition marker"),
            }
        };
        let after_marker = first[marker_end..].trim_start_matches([' ', '\t', '\u{b}', '\u{c}']);
        let start = if after_marker.trim_end_matches(['\r', '\n']).is_empty() {
            range.start + first.len()
        } else {
            range.start + first.len() - after_marker.len()
        };
        Self {
            content: start..range.end,
            first_line_end: range.start + first.len(),
            containers: containers.to_vec(),
            edits: Vec::new(),
            number: 0,
        }
    }

    fn render(&self, source: &str, numbers: &[Option<usize>]) -> String {
        let mut output = Output::new(source, &self.edits, numbers, self.content.len());
        let mut start = self.content.start;
        while start < self.content.end {
            let part = line(&source[start..self.content.end]);
            let end = start + part.len();
            let mut prefix = Prefix::new(part);
            if start >= self.first_line_end {
                prefix.containers(&self.containers);
                prefix.spaces(4);
            }
            output.append(end - prefix.rest.len()..end, prefix.tab_spaces);
            start = end;
        }
        output.text
    }
}

struct Edit<'a> {
    range: Range<usize>,
    replacement: Replacement<'a>,
}

enum Replacement<'a> {
    Link { reference: usize, escape_bang: bool },
    Remove(&'a str),
}

fn removal<'a>(source: &'a str, range: &Range<usize>, containers: &[Container], floor: usize) -> Edit<'a> {
    let first = line(&source[range.clone()]);
    let start = line_start(source, range.start).max(floor);
    let prefix = &source[start..range.start];
    let keep_prefix = !prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'>'));
    let eol = &first[first.trim_end_matches(['\r', '\n']).len()..];
    if keep_prefix {
        // A definition can share a line with its list marker. Preserve that
        // marker's line ending, but not a second blank line, which would
        // detach the surviving contents from the now-empty marker line.
        return Edit { range: range.clone(), replacement: Replacement::Remove(eol) };
    }
    let mut end = range.start + first.len();
    let mut next = end;
    // Retain separator lines consumed at the end of a definition. The same
    // whitespace remains part of the note itself (e.g. in an open code fence).
    while next < range.end {
        let part = line(&source[next..range.end]);
        let mut prefix = Prefix::new(part);
        prefix.containers(containers);
        next += part.len();
        if !prefix.rest.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')) {
            end = next;
        }
    }
    Edit { range: start..end, replacement: Replacement::Remove("") }
}

/// Copy untouched bytes verbatim, applying only edits that intersect this slice.
struct Output<'a, 'e> {
    source: &'a str,
    edits: &'e [Edit<'a>],
    numbers: &'e [Option<usize>],
    cursor: usize,
    text: String,
}

impl<'a, 'e> Output<'a, 'e> {
    fn new(source: &'a str, edits: &'e [Edit<'a>], numbers: &'e [Option<usize>], capacity: usize) -> Self {
        Self { source, edits, numbers, cursor: 0, text: String::with_capacity(capacity) }
    }

    fn append(&mut self, range: Range<usize>, tab_spaces: usize) {
        let mut start = range.start.max(self.cursor);
        if start == range.start && self.edits.first().is_none_or(|edit| edit.range.start > start) {
            self.text.extend(std::iter::repeat_n(' ', tab_spaces));
        }
        while let Some((edit, rest)) = self.edits.split_first() {
            if edit.range.start >= range.end {
                break;
            }
            self.edits = rest;
            if edit.range.end <= start {
                continue;
            }
            match edit.replacement {
                Replacement::Remove(eol) => {
                    if start < edit.range.start {
                        self.text.push_str(&self.source[start..edit.range.start]);
                    }
                    self.text.push_str(eol);
                }
                Replacement::Link { reference, escape_bang } => {
                    let Some(number) = self.numbers[reference] else { continue };
                    self.text.push_str(&self.source[start..edit.range.start]);
                    if escape_bang {
                        self.text.push_str(r"\!");
                    }
                    let _ = write!(self.text, r"[\[{number}\]]({LINK_PREFIX}{number})");
                }
            }
            start = edit.range.end;
        }
        if start < range.end {
            self.text.push_str(&self.source[start..range.end]);
        }
        self.cursor = start.max(range.end);
    }
}

fn line(source: &str) -> &str {
    let Some(end) = source.find(['\r', '\n']) else { return source };
    let eol = if source[end..].starts_with("\r\n") { 2 } else { 1 };
    &source[..end + eol]
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset].rfind(['\r', '\n']).map_or(0, |index| index + 1)
}

#[derive(Clone, Copy)]
enum Container {
    Quote,
    Indent(usize),
}

// Track virtual columns so a tab partially consumed by a container retains
// its remaining spaces. No tab inside the note or code content is touched.
#[derive(Clone, Copy)]
struct Prefix<'a> {
    rest: &'a str,
    column: usize,
    tab_spaces: usize,
}

impl<'a> Prefix<'a> {
    fn new(rest: &'a str) -> Self {
        Self { rest, column: 0, tab_spaces: 0 }
    }

    fn spaces(&mut self, width: usize) -> usize {
        let start = self.column;
        while self.column - start < width {
            if self.tab_spaces > 0 {
                self.tab_spaces -= 1;
            } else {
                match self.rest.as_bytes().first() {
                    Some(b' ') => self.rest = &self.rest[1..],
                    Some(b'\t') => {
                        self.rest = &self.rest[1..];
                        self.tab_spaces = 3 - self.column % 4;
                    }
                    _ => break,
                }
            }
            self.column += 1;
        }
        self.column - start
    }

    fn containers(&mut self, containers: &[Container]) {
        for container in containers {
            match *container {
                Container::Indent(indent) => {
                    if self.spaces(indent) < indent {
                        break; // A lazily continued paragraph may omit its prefix.
                    }
                }
                Container::Quote => {
                    self.spaces(3);
                    let Some(rest) = self.rest.strip_prefix('>') else { break };
                    self.rest = rest;
                    self.column += 1;
                    self.spaces(1);
                }
            }
        }
    }
}

fn item_indent(source: &str, start: usize) -> usize {
    // The item offset includes the optional pre-marker indent, measured in
    // columns even when a preceding container consumed part of a tab.
    let tail = &source[start..];
    let item = tail.trim_start_matches([' ', '\t', '>']);
    let before = tail.len() - item.len();
    let marker_start = start + before;
    let digits = item.bytes().take_while(u8::is_ascii_digit).count();
    let marker = digits + 1;
    let mut prefix = Prefix::new(&item[marker..]);
    prefix.column = source[line_start(source, marker_start)..marker_start].bytes().fold(0, |column, byte| {
        column + if byte == b'\t' { 4 - column % 4 } else { 1 }
    }) + marker;
    let padding = prefix.spaces(5);
    before + marker + if (1..=4).contains(&padding) { padding } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn numbers_by_first_reference_and_keeps_first_definition() {
        let source = concat!(
            "First[^B], second[^a], again[^b], missing[^missing].\n\n",
            "[^a]: Alpha\n",
            "[^b]: Bravo\n",
            "[^B]: Discard this duplicate.\n",
            "[^unused]: Unreferenced\n",
            "[^last]: Also unreferenced",
        );
        let footnotes = rewrite(source).unwrap();
        assert_eq!(
            footnotes.body,
            "First[\\[1\\]](omgui-footnote:1), second[\\[2\\]](omgui-footnote:2), \
             again[\\[1\\]](omgui-footnote:1), missing[^missing].\n\n",
        );
        assert_eq!(
            footnotes.notes.iter().map(|note| note.trim_end()).collect::<Vec<_>>(),
            ["Bravo", "Alpha", "Unreferenced", "Also unreferenced"],
        );
    }

    #[test]
    fn ignores_literals_and_preserves_code_bytes() {
        let literals = concat!(
            r"\[^note] `[^note]` $x_{[^note]}$",
            "\r\n\r\n",
            "```txt\r\n",
            "[^note]: not a definition  \r\n\t[^note]\r\n",
            "```\r\n\r\n",
            "\\[^note]: not a definition either\r\n",
        );
        assert!(rewrite(literals).is_none());
        assert!(rewrite("A message with only an unresolved [^note].").is_none());
        assert!(rewrite("Ordinary Markdown with a [link](/path).").is_none());

        let source = format!("{literals}\r\nReally![^note].\r\n\r\n[^note]: Actual note");
        let footnotes = rewrite(&source).unwrap();
        assert_eq!(
            footnotes.body,
            format!("{literals}\r\nReally\\![\\[1\\]](omgui-footnote:1).\r\n\r\n"),
        );
        assert_eq!(footnotes.notes, ["Actual note"]);
    }

    #[test]
    fn dedents_paragraphs_and_preserves_nested_code_indentation() {
        let source = concat!(
            "Read[^note].\r\n\r\n",
            "[^note]: First *paragraph*.\r\n",
            "\tStill the first paragraph.\r\n\r\n",
            "    Second paragraph with [a link](/path).\r\n\r\n",
            "    ```text\r\n",
            "    \t[^literal]  \r\n",
            "      another line\r\n",
            "    ```\r\n\r\n",
            "        indented_code();  \r\n\r\n",
            "# Ordinary heading\r\n",
        );
        let footnotes = rewrite(source).unwrap();
        assert_eq!(footnotes.body, "Read[\\[1\\]](omgui-footnote:1).\r\n\r\n\r\n# Ordinary heading\r\n");
        assert_eq!(
            footnotes.notes[0].strip_suffix("\r\n").unwrap(),
            concat!(
                "First *paragraph*.\r\n",
                "Still the first paragraph.\r\n\r\n",
                "Second paragraph with [a link](/path).\r\n\r\n",
                "```text\r\n",
                "\t[^literal]  \r\n",
                "  another line\r\n",
                "```\r\n\r\n",
                "    indented_code();  \r\n",
            ),
        );
    }

    #[test]
    fn keeps_list_table_and_quote_source_around_edits() {
        let source = concat!(
            "- [normal link][elsewhere]\n",
            "- List item[^note]\n\n",
            "> Quote[^note]\n",
            ">\n",
            "> [^note]: Quoted note\n",
            ">     continuation\n",
            ">\n",
            "> **Still quoted.**\n\n",
            "| key | value |\n",
            "| --- | --- |\n",
            "| x | value[^note] |\n\n",
            "[elsewhere]: /ordinary\n",
        );
        let footnotes = rewrite(source).unwrap();
        assert_eq!(
            footnotes.body,
            concat!(
                "- [normal link][elsewhere]\n",
                "- List item[\\[1\\]](omgui-footnote:1)\n\n",
                "> Quote[\\[1\\]](omgui-footnote:1)\n",
                ">\n",
                ">\n",
                "> **Still quoted.**\n\n",
                "| key | value |\n",
                "| --- | --- |\n",
                "| x | value[\\[1\\]](omgui-footnote:1) |\n\n",
                "[elsewhere]: /ordinary\n",
            ),
        );
        assert_eq!(footnotes.notes[0].trim_end(), "Quoted note\ncontinuation");
    }

    #[test]
    fn dedents_a_note_inside_a_list_item_without_joining_lines() {
        let source = concat!(
            "See[^note].\n\n",
            "- [^note]: First line\n",
            "      second line\n\n",
            "  After the note, still in the list item.\n",
            "- Next item.\n",
        );
        let footnotes = rewrite(source).unwrap();
        assert_eq!(
            footnotes.body,
            concat!(
                "See[\\[1\\]](omgui-footnote:1).\n\n",
                "- \n",
                "  After the note, still in the list item.\n",
                "- Next item.\n",
            ),
        );
        assert_eq!(footnotes.notes[0].trim_end(), "First line\nsecond line");
    }

    #[test]
    fn rewrites_references_inside_notes_without_leaking_the_definition() {
        let source = concat!(
            "See[^outer].\n\n",
            "[^outer]: Also see[^inner].\n",
            "[^inner]: The other note.",
        );
        let footnotes = rewrite(source).unwrap();
        assert_eq!(footnotes.body, "See[\\[1\\]](omgui-footnote:1).\n\n");
        assert_eq!(footnotes.notes, ["Also see[\\[2\\]](omgui-footnote:2).\n", "The other note."]);
    }

    #[test]
    fn accepts_an_escaped_bracket_in_a_label_and_a_block_on_the_next_line() {
        let source = "See[^a\\]b].\n\n[^a\\]b]:\n    > A Markdown quote\n";
        let footnotes = rewrite(source).unwrap();
        assert_eq!(footnotes.body, "See[\\[1\\]](omgui-footnote:1).\n\n");
        assert_eq!(footnotes.notes, ["> A Markdown quote\n"]);
    }
}
