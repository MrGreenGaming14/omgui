use omgui_jam::run::Run;
use omgui_util::error::Result;

use crate::delegation::Runtime;

pub(super) fn migrate(app: &Runtime, root: &str) {
    let Some(entries) = app.report("Can't list legacy jam runs", app.services.boards.legacy_runs(root)) else { return };
    for (id, record, layout) in entries {
        app.report("Can't migrate legacy jam run", migrate_run(app, root, &id, &record, layout.as_deref()));
    }
}

fn migrate_run(app: &Runtime, root: &str, id: &str, record: &str, layout: Option<&str>) -> Result<()> {
    let store = &app.services.run_store;
    let status = if store.exists(root, id) {
        // The separate store may already have a newer state than the board record.
        store.load(root, id)?.status
    } else {
        let run = match Run::from_legacy_record(record) {
            Ok(run) if run.id == id => run,
            Ok(run) => {
                tracing::warn!(root, run = id, record_id = %run.id, "Legacy Jam run ID does not match its board entry");
                return Ok(());
            }
            Err(error) => {
                tracing::warn!(root, run = id, %error, "Can't parse legacy Jam run");
                return Ok(());
            }
        };
        store.save(root, &run)?;
        if let Some(layout) = layout && store.layout(root, id)?.is_none() {
            store.save_layout(root, id, layout)?;
        }
        run.status
    };
    app.services.boards.clear_legacy_run(root, id, status.as_str())
}
