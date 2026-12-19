mod platform;
mod process;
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
async fn grant_user_tile(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<Option<String>> {
    user_tiles::grant(data_dir, id, allow, reviewed).await
}

#[napi]
async fn user_tile_state(data_dir: String, instance: String, revision: String, session: Option<String>) -> Result<String> {
    user_tiles::state(data_dir, instance, revision, session).await
}

#[napi]
async fn persist_user_tile(data_dir: String, instance: String, revision: String, value: String) -> Result<()> {
    user_tiles::persist(data_dir, instance, revision, value).await
}
