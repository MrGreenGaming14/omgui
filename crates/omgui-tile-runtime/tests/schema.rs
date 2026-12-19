#[test]
fn released_schemas_match_snapshots() {
    for &api in omgui_tile_runtime::VERSIONS {
        let path = format!("{}/schema/v{api}.json", env!("CARGO_MANIFEST_DIR"));
        let generated = serde_json::to_string_pretty(&omgui_tile_runtime::schema(api).unwrap()).unwrap() + "\n";
        if std::env::var_os("TILE_API_BLESS").is_some() {
            std::fs::write(&path, &generated).unwrap();
        }
        let snapshot = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert!(generated == snapshot, "tile api v{api} schema differs from {path}; released versions are frozen");
    }
}

#[test]
fn unknown_versions_have_no_schema() {
    assert!(omgui_tile_runtime::schema(0).is_none());
    assert!(omgui_tile_runtime::limits(2).is_none());
}
