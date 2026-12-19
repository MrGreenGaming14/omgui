mod mermaid;

use napi as _;
use napi_derive::napi;

#[napi]
async fn render_mermaid_preview(source: String) -> mermaid::MermaidPreview {
    mermaid::preview(source).await
}
