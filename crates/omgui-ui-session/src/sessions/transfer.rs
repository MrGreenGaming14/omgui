use std::path::PathBuf;

use iced::Element;
use omgui_harness::native::NativeSession;

use omgui_ui_core::app::{App, Message};

#[derive(Clone, Debug)]
pub enum Msg { Path(String), ImportPath, Import(PathBuf), Refresh, ExportPath(String), Export { xml: bool }, Close }

/// The import/export screen: native sessions found, the paths typed and the last outcome.
#[derive(Default)]
pub struct State { pub found: Vec<NativeSession>, pub path: String, pub export_path: String, pub status: Option<String> }

pub fn view_screen(app: &App) -> Element<'_, Message> { (crate::hooks::lifecycle(app).transfer_screen)(app) }
