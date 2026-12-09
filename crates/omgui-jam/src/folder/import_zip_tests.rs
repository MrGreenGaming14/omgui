#[test]
fn zip_import_preserves_existing_staging_named_jam_and_cleans_up() {
    const JAM: &str = "[[node]]\nid = 'a'\nrun = ['check.sh']\noutcomes = ['ok']\n";
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path().join("jams");
    let sentinel = jams.join(".ci.importing/.ci.importing.jam");
    std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    std::fs::write(&sentinel, JAM).unwrap();
    std::fs::write(sentinel.with_file_name("check.sh"), "exit 0\n").unwrap();

    let archive = dir.path().join("ci.zip");
    let write_zip = |fail_extraction| {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("ci/ci.jam", options).unwrap();
        writer.write_all(JAM.as_bytes()).unwrap();
        writer.start_file("ci/check.sh", options).unwrap();
        writer.write_all(b"exit 0\n").unwrap();
        if fail_extraction {
            writer.start_file("ci/check.sh/nested", options).unwrap();
        }
        writer.finish().unwrap();
    };

    write_zip(true);
    let error = import_zip(&archive, &jams).unwrap_err();
    assert!(error.contains("nested"), "{error}");
    assert!(!jams.join("ci").exists());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 1);

    write_zip(false);
    assert_eq!(import_zip(&archive, &jams).unwrap(), "ci");
    assert_eq!(std::fs::read_to_string(jams.join("ci/ci.jam")).unwrap(), JAM);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 2);
}
