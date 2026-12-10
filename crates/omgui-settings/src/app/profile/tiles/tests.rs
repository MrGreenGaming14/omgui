use super::*;

#[test]
fn tab_ids_parse_canonically_and_number_from_the_smallest_gap() {
    assert_eq!(tile_tab("gh"), "tile.gh");
    assert_eq!(parse_tile_tab("tile.gh"), Some(("gh", None)));
    assert_eq!(parse_tile_tab("tile.gh#3"), Some(("gh", Some(3))));
    for bad in ["gh", "tile.", "tile.GH", "tile.gh#0", "tile.gh#01", "tile.gh#x", "tile.gh#", "tile.a.b"] {
        assert_eq!(parse_tile_tab(bad), None, "{bad}");
    }
    assert_eq!(next_tile_tab("gh", ["chat", "tile.gh#1", "tile.gh#3", "tile.other#2"]), "tile.gh#2");
    assert_eq!(next_tile_tab("gh", []), "tile.gh#1");
}

#[test]
fn instances_round_trip_per_tab_and_remove_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(tmp.path().join("profiles"));
    let a = TileInstance { params: serde_json::json!({"limit": 5}).as_object().unwrap().clone(), saved: Some(serde_json::json!([1, "x"])) };
    store.save_tile_instance("p", "tile.gh#2", &a).unwrap();
    store.save_tile_instance("p", "tile.gh-2", &TileInstance::default()).unwrap();
    assert!(store.dir("p").join("tiles/tile.gh.2.json").is_file());
    assert_eq!(store.load_tile_instance("p", "tile.gh#2"), Some(a));
    assert_eq!(store.load_tile_instance("p", "tile.gh-2"), Some(TileInstance::default()));
    assert_eq!(store.load_tile_instance("p", "tile.gh"), None);
    std::fs::write(store.dir("p").join("tiles/tile.gh.json"), "{oops").unwrap();
    assert_eq!(store.load_tile_instance("p", "tile.gh"), None);
    store.remove_tile_instance("p", "tile.gh#2").unwrap();
    store.remove_tile_instance("p", "tile.gh#2").unwrap();
    assert_eq!(store.load_tile_instance("p", "tile.gh#2"), None);
    assert!(store.save_tile_instance("p", "chat", &TileInstance::default()).is_err());
    assert!(store.save_tile_instance("../x", "tile.gh", &TileInstance::default()).is_err());
}
