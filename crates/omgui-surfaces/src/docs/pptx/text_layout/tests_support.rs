use super::*;

pub fn props(size: f32) -> RunProps {
    RunProps {
        size,
        bold: false,
        italic: false,
        underline: None,
        strike: None,
        baseline: 0.0,
        caps: None,
        font: "Liberation Sans".into(),
        color: Color([0, 0, 0, 255]),
        highlight: None,
        spacing: 0.0,
        link: None,
    }
}

pub fn body(paragraphs: &[&str]) -> TextBody {
    TextBody {
        body: BodyProps {
            insets: (0.0, 0.0, 0.0, 0.0),
            anchor: Anchor::Top,
            anchor_center: false,
            vertical: "horz".into(),
            wrap: true,
            autofit: Autofit::None,
            rotation: 0.0,
            columns: 1,
        },
        paragraphs: paragraphs
            .iter()
            .map(|text| Paragraph {
                props: ParaProps {
                    level: 0,
                    align: Align::Left,
                    indent: 0.0,
                    margin_left: 0.0,
                    space_before: Spacing::Points(0.0),
                    space_after: Spacing::Points(0.0),
                    line_spacing: Spacing::Percent(1.0),
                    rtl: false,
                    bullet: Bullet { kind: BulletKind::None, font: None, color: None, size: 1.0, size_points: None },
                },
                runs: vec![Run { text: (*text).into(), kind: RunKind::Text, props: props(20.0) }],
                end: props(20.0),
                bullet: None,
            })
            .collect(),
        rect: None,
    }
}
