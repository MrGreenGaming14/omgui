use super::*;
use crate::chat::transcript::prose::Streamed;

#[test]
fn preprocess_and_render_table() {
    let cases: &[(&str, Option<&str>)] = &[
        ("plain text", None),
        ("from $5 to $10", None),
        ("Prices: $5-$10", None),
        (r"escaped \$x\$ stays", None),
        ("inline code `$x^2$` stays", None),
        ("```\n$$x^2$$\n```", None),
        ("raw \u{E000}text stays", None),
        ("inline $a_1 + b_2$ works", Some("inline `\u{E000}a_1 + b_2` works")),
        ("## Energy $E=mc^2$", Some("## Energy `\u{E000}E=mc^2`")),
        ("$$\n\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}\n$$", Some("\n\n```math\n\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}\n```\n\n")),
    ];
    for &(input, want) in cases {
        assert_eq!(preprocess(input).as_deref(), want, "input: {input:?}");
    }
    assert!(render(r"\frac{1}{2}", false, 14.0, Color::WHITE).is_some()); // lint:allow
    assert!(render(r"\notarealcommand{", false, 14.0, Color::WHITE).is_none()); // lint:allow
}

#[test]
fn streaming_matches_reopen() {
    let cases: &[&[&str]] = &[
        &["Compute $x^", "2 + y^2$ and\n$", "$\n\\frac{1}{2}\n$", "$"],
        &["[label $x$]", ": https://example.com\n\nVisible"],
    ];
    for chunks in cases {
        let (mut streamed, mut acc) = (Streamed::default(), String::new());
        for &chunk in *chunks {
            acc.push_str(chunk);
            streamed.append(&acc, chunk);
        }
        let reopened = Streamed::new(&acc);
        assert_eq!(format!("{:?}", streamed.items().collect::<Vec<_>>()), format!("{:?}", reopened.items().collect::<Vec<_>>()), "input: {acc:?}");
    }
}
