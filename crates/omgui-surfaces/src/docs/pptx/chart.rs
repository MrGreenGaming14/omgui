//! `c:chartSpace` → [`Chart`]: plot types, series with their cached categories and values, colours.

use super::model::*;
use super::theme::Colors;
use super::xml::Node;

pub(crate) fn parse_chart(root: &Node, colors: Colors<'_>) -> Chart {
    let empty = Node::default();
    let chart = root.child("chart").unwrap_or(&empty);
    let plot_area = chart.child("plotArea").unwrap_or(&empty);
    let plots: Vec<ChartPlot> = plot_area.children.iter().filter(|c| c.name.ends_with("Chart")).map(|p| plot(p, colors)).collect();
    let deleted = chart.child("autoTitleDeleted").and_then(|d| d.flag("val")).unwrap_or(false);
    let title = chart.child("title").and_then(|t| {
        let rich = rich_text(t);
        if !rich.is_empty() {
            return Some(rich);
        }
        let mut series = plots.iter().flat_map(|p| &p.series);
        match (series.next(), series.next(), deleted) {
            (Some(only), None, false) => only.name.clone(),
            _ => None,
        }
    });
    let legend = chart.child("legend").map(|l| match l.child("legendPos").and_then(|p| p.attr("val")) {
        Some("l") => LegendPosition::Left,
        Some("t") => LegendPosition::Top,
        Some("b") => LegendPosition::Bottom,
        Some("tr") => LegendPosition::TopRight,
        _ => LegendPosition::Right,
    });
    let axes = plot_area
        .children
        .iter()
        .filter(|c| matches!(c.name.as_str(), "catAx" | "valAx" | "dateAx" | "serAx"))
        .map(|a| Axis {
            kind: a.name.clone(),
            deleted: a.child("delete").and_then(|d| d.flag("val")).unwrap_or(false),
            position: a.child("axPos").and_then(|p| p.attr("val")).unwrap_or("b").to_owned(),
        })
        .collect();
    let text_size = root.path(&["txPr", "p", "pPr", "defRPr"]).and_then(|d| d.int("sz")).map(|sz| sz as f32 / 100.0);
    Chart { title, legend, plots, axes, text_size }
}

fn rich_text(title: &Node) -> String {
    let Some(rich) = title.path(&["tx", "rich"]) else { return String::new() };
    rich.all("p")
        .map(|p| {
            let mut ts = Vec::new();
            p.descendants("t", &mut ts);
            ts.iter().map(|t| t.text.as_str()).collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn val<'a>(n: &'a Node, name: &str) -> Option<&'a str> {
    n.child(name)?.attr("val")
}

fn plot(p: &Node, colors: Colors<'_>) -> ChartPlot {
    let kind = match p.name.as_str() {
        "barChart" | "bar3DChart" => ChartKind::Bar { horizontal: val(p, "barDir") == Some("bar") },
        "lineChart" | "line3DChart" => ChartKind::Line,
        "pieChart" | "pie3DChart" | "ofPieChart" => ChartKind::Pie { doughnut: false },
        "doughnutChart" => ChartKind::Pie { doughnut: true },
        "areaChart" | "area3DChart" => ChartKind::Area,
        "scatterChart" => ChartKind::Scatter,
        "radarChart" => ChartKind::Radar,
        "bubbleChart" => ChartKind::Bubble,
        other => ChartKind::Other(other.to_owned()),
    };
    let bar = matches!(kind, ChartKind::Bar { .. });
    let pie = matches!(kind, ChartKind::Pie { .. });
    let vary_colors = p.child("varyColors").map(|v| v.flag("val").unwrap_or(true)).unwrap_or(false);
    let series = p.all("ser").enumerate().map(|(i, s)| series(s, i, vary_colors && (pie || p.all("ser").count() == 1), colors)).collect();
    ChartPlot {
        grouping: val(p, "grouping").unwrap_or(if bar { "clustered" } else { "standard" }).to_owned(),
        kind,
        vary_colors,
        series,
    }
}

fn accent(colors: Colors<'_>, i: usize) -> Color {
    colors.scheme(&format!("accent{}", i % 6 + 1))
}

/// Most points kept per data reference; `ptCount`/`idx` beyond it are ignored rather than allocated.
const MAX_POINTS: usize = 100_000;

/// Cached points of a data reference (`strRef`/`numRef`/`multiLvlStrRef`/literals), by `idx`.
fn cache(source: Option<&Node>) -> Vec<Option<String>> {
    let Some(source) = source else { return Vec::new() };
    let data = source.children.iter().find_map(|r| match r.name.as_str() {
        "strRef" => r.child("strCache"),
        "numRef" => r.child("numCache"),
        "multiLvlStrRef" => r.path(&["multiLvlStrCache", "lvl"]),
        "strLit" | "numLit" => Some(r),
        _ => None,
    });
    let Some(data) = data else { return Vec::new() };
    let pts: Vec<(usize, String)> = data
        .all("pt")
        .filter_map(|p| Some((usize::try_from(p.int("idx")?.max(0)).ok()?, p.child("v")?.text.trim().to_owned())))
        .filter(|(i, _)| *i < MAX_POINTS)
        .collect();
    let count = data
        .child("ptCount")
        .and_then(|c| c.int("val"))
        .map_or(0, |c| usize::try_from(c.max(0)).unwrap_or(MAX_POINTS))
        .min(MAX_POINTS)
        .max(pts.iter().map(|(i, _)| i + 1).max().unwrap_or(0));
    let mut out = vec![None; count];
    for (i, v) in pts {
        out[i] = Some(v);
    }
    out
}

/// Cached numbers; non-finite values (`NaN`, `inf`) are treated as missing points.
fn numbers(source: Option<&Node>) -> Vec<Option<f64>> {
    cache(source).into_iter().map(|v| v.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite())).collect()
}

fn fill_color(sp_pr: Option<&Node>, colors: Colors<'_>) -> Option<Color> {
    let sp_pr = sp_pr?;
    sp_pr
        .child("solidFill")
        .or_else(|| sp_pr.path(&["ln", "solidFill"]))
        .and_then(|f| colors.color_in(f))
}

fn series(s: &Node, position: usize, vary: bool, colors: Colors<'_>) -> Series {
    let index = s.child("idx").and_then(|i| i.int("val")).map_or(position, |i| i.max(0) as usize);
    let name = s.child("tx").and_then(|tx| match tx.child("v") {
        Some(v) => Some(v.text.trim().to_owned()),
        None => cache(Some(tx)).into_iter().flatten().next(),
    });
    let scatter = s.child("xVal").is_some() || s.child("yVal").is_some();
    let (categories, values, x_values) = if scatter {
        (Vec::new(), numbers(s.child("yVal")), numbers(s.child("xVal")))
    } else {
        (cache(s.child("cat")).into_iter().map(Option::unwrap_or_default).collect(), numbers(s.child("val")), Vec::new())
    };
    let color = fill_color(s.child("spPr"), colors).unwrap_or_else(|| accent(colors, index));
    let explicit: Vec<(usize, Color)> = s
        .all("dPt")
        .filter_map(|d| Some((d.child("idx")?.int("val")?.max(0) as usize, fill_color(d.child("spPr"), colors)?)))
        .collect();
    let point_colors = if vary || !explicit.is_empty() {
        (0..values.len())
            .map(|i| {
                explicit.iter().find(|(p, _)| *p == i).map(|(_, c)| *c).unwrap_or_else(|| if vary { accent(colors, i) } else { color })
            })
            .collect()
    } else {
        Vec::new()
    };
    let line = s.child("spPr").and_then(|sp| sp.child("ln")).is_none_or(|ln| ln.child("noFill").is_none());
    Series { name, categories, values, x_values, color, point_colors, line }
}

#[cfg(test)]
mod tests {
    use super::super::xml::parse;
    use super::*;

    #[test]
    fn cached_numbers_drop_non_finite_values_and_bound_point_counts() {
        let pt = |i: u64, v: &str| format!("<c:pt idx=\"{i}\"><c:v>{v}</c:v></c:pt>");
        let xml = format!(
            "<c:val xmlns:c=\"c\"><c:numRef><c:numCache><c:ptCount val=\"999999999999\"/>{}{}{}{}{}</c:numCache></c:numRef></c:val>",
            pt(0, "1.5"),
            pt(1, "NaN"),
            pt(2, "inf"),
            pt(3, "1e999"),
            pt(u64::MAX / 2, "7"),
        );
        let val = parse(&xml).unwrap();
        let values = numbers(Some(&val));
        assert_eq!(values.len(), MAX_POINTS);
        assert_eq!(values[..5], [Some(1.5), None, None, None, None]);
    }
}
