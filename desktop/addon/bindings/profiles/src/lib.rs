mod platform;
mod profiles;
mod user_tiles;

use napi::Result;
use napi_derive::napi;

#[napi]
async fn user_tiles(data_dir: String, known: Option<String>) -> Result<Option<String>> {
    user_tiles::list(data_dir, known).await
}

#[napi]
async fn save_user_tile(data_dir: String, input: String) -> Result<()> {
    user_tiles::save(data_dir, input).await
}

#[napi]
async fn user_tile_preview(source: String, session_read: bool) -> Result<String> {
    user_tiles::preview(source, session_read).await
}

#[napi]
async fn review_user_tile(data_dir: String, id: String) -> Result<String> {
    user_tiles::review(data_dir, id).await
}

#[napi]
async fn grant_user_tile(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<()> {
    user_tiles::grant(data_dir, id, allow, reviewed).await
}

#[napi]
async fn run_user_tile(data_dir: String, instance: String, session: Option<String>, event: Option<String>,
    expected: Option<String>) -> Result<String> {
    user_tiles::run(data_dir, instance, session, event, expected).await
}

#[cfg(test)]
use omgui_app_node as _;
