use super::*;
use iced_test::selector::Candidate;
use std::fmt::Write;

// The right pane of a 1440×900 window: 30% of the area beside the sidebar, less the pane dividers.
const DOCK: Size = Size::new(344.0, 840.0);

fn open_pdf() -> (tokio::runtime::Runtime, State) {
    let stream = "BT /F1 20 Tf 30 740 Td (Hello from a PDF) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, object) in objects.into_iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let start = pdf.len();
    write!(pdf, "{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("example.pdf");
    std::fs::write(&path, pdf).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let fonts = Fonts::none();
    let surface = rt.block_on(omgui_surfaces::docs::DocsServer::new(fonts.clone()).open_file(path)).unwrap();
    let (mut tab, task) = State::open(Arc::new(surface), &fonts);
    settle(&rt, &mut tab, task);
    (rt, tab)
}

fn settle(rt: &tokio::runtime::Runtime, tab: &mut State, task: Task<Message>) {
    use futures::StreamExt;
    let mut tasks = vec![task];
    rt.block_on(async {
        while let Some(task) = tasks.pop() {
            let Some(mut stream) = iced_runtime::task::into_stream(task) else { continue };
            while let Some(action) = stream.next().await {
                if let iced_runtime::Action::Output(message) = action {
                    tasks.push(tab.update(message).0);
                }
            }
        }
    });
}

#[test]
fn pdf_at_default_dock_width_fits_search_and_prioritizes_source() {
    let (rt, mut tab) = open_pdf();
    let mut rendered = iced_test::Simulator::with_size(iced::Settings::default(), DOCK, tab.view(false));
    let search = rendered.find(|candidate: Candidate<'_>| match candidate {
        Candidate::TextInput { visible_bounds, .. } => visible_bounds,
        _ => None,
    }).unwrap();
    rendered.click("Code").unwrap(); // lint:allow
    for message in rendered.into_messages() {
        let (task, _) = tab.update(message);
        settle(&rt, &mut tab, task);
    }
    let mut code = iced_test::Simulator::with_size(iced::Settings::default(), DOCK, tab.view(false));
    let list = code.find(|candidate: Candidate<'_>| match candidate {
        Candidate::Scrollable { visible_bounds, .. } => visible_bounds,
        _ => None,
    }).unwrap();
    let source = code.find(|candidate: Candidate<'_>| match candidate {
        Candidate::Focusable { visible_bounds, .. } => visible_bounds,
        _ => None,
    }).unwrap();
    let tokens = omgui_ui_kit::theme::tokens();
    let needed = omgui_ui_kit::text::measure_text_width("Search", tokens.text(TextRole::Body), tokens.font(TextRole::Body)) // lint:allow
        + style::input_padding(sp(Sp::Xs)).x();
    assert!(search.width >= needed && source.width > list.width,
        "search: {}px (needs {needed}px); source: {}px, parts: {}px", search.width, source.width, list.width);
}
