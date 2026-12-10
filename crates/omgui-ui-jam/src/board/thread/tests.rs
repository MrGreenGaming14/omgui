use super::*;

#[test]
fn highlights_whole_board_mentions_across_markdown_span_boundaries() {
    let source = "@impl[2], **@uart/impl[1]**, @rtl-lead.fix and `@code[9]`.";
    let Some(markdown::Item::Paragraph(paragraph)) = markdown::parse(source).next() else { panic!("expected a paragraph"); };
    let t = tokens();
    let color = t.color(C::Mention);
    let styled = mention_spans(paragraph.spans(style::markdown(&t).style), USER, color);
    assert_eq!(styled.iter().filter(|span| span.color == Some(color)).map(|span| &*span.text).collect::<Vec<_>>(),
        ["@impl[2]", "@uart/impl[1]", "@rtl-lead.fix"]);
}
