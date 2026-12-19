#[cfg(test)]
use omgui_app_node as _;

pub mod updates;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_node_workspace::{blocking, operation_error};

#[napi]
async fn migrate_legacy_data(data_dir: String) -> Result<()> {
    blocking(move || {
        let data = std::path::Path::new(&data_dir);
        let base = data.parent().filter(|_| data.file_name().is_some_and(|name| name == "omgui"))
            .ok_or_else(|| Error::new(Status::InvalidArg, "Expected the Oh My GUI data directory"))?;
        match omgui_exec::paths::migrate_data_dir(base, "loa", "omgui") {
            Ok(_) => Ok(()),
            Err(_) if data.is_dir() => Ok(()),
            Err(error) => Err(operation_error("Move the legacy loa data directory to omgui", error)),
        }
    }).await
}
