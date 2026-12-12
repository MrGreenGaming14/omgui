use super::*;

#[test]
fn args_round_trip_and_frames_parse() {
    let mut config = OmpBridgeConfig::new("/work", "/state");
    (config.program, config.tools, config.config_overlays) = ("/opt/omp".into(), vec!["read".into(), "edit".into()], vec!["/c.yml".into()]);
    let McpTransport::Stdio { command, args, .. } = config.session_spec(Path::new("/usr/bin/omgui-bridge"), &["omp-bridge"]).transport else { panic!("stdio") };
    assert_eq!((command.as_str(), args[0].as_str()), ("/usr/bin/omgui-bridge", "omp-bridge"));
    let parsed = OmpBridgeConfig::parse(args.into_iter().skip(1)).unwrap();
    assert_eq!((parsed.cwd, parsed.state_dir, parsed.program), (config.cwd, config.state_dir, config.program));
    assert_eq!((parsed.tools, parsed.config_overlays), (config.tools, config.config_overlays));
    for bad in [&["--cwd"][..], &["--bogus", "x"]] {
        assert_eq!(OmpBridgeConfig::parse(bad.iter().map(|a| (*a).to_owned())).unwrap_err().code, Errc::InvalidArgument);
    }
    let dumped = vec![json!({"name": "read", "description": "Read files", "parameters": {"type": "object"}}), json!({"name": "lsp"})];
    assert!(select_tools(dumped.clone(), &["lsp".to_owned()]).is_err() && select_tools(dumped, &["x".to_owned()]).is_err());
    let result = json!({"content": [{"type": "text", "text": "stale tag"}, {"type": "image", "data": "aGk=", "mimeType": "image/png"}]});
    let out = tool_output(Some(&result), true);
    assert!(out.is_error);
    assert_eq!(out.blocks, [OutputBlock::Text("stale tag".into()), OutputBlock::Image { mime: "image/png".into(), data: "hi".into() }]);
}
