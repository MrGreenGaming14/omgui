use super::*;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Args {
    word: String,
}

#[tokio::test]
async fn typed_tools_expose_schemas_and_dispatch_calls() {
    let shout = ToolSpec::typed("shout", "uppercases", |ctx: CallCtx, args: Args| async move {
        Ok(match args.word.as_str() {
            "" => ToolOutput::error("empty"),
            w => ToolOutput::text(format!("{}:{}", ctx.session_id, w.to_uppercase())),
        })
    })
    .read_only();
    assert_eq!((shout.read_only, shout.destructive), (true, false));
    assert_eq!(shout.input_schema["properties"]["word"]["type"], "string");
    assert_eq!(shout.input_schema["required"], serde_json::json!(["word"]));
    let tools = [shout];
    let missing = "invalid arguments for `shout`: missing field `word`";
    for (tool, args, want) in [
        ("shout", serde_json::json!({"word": "hi"}), Ok(ToolOutput::text("s:HI"))),
        ("shout", serde_json::json!({"word": ""}), Ok(ToolOutput::error("empty"))),
        ("shout", Json::Null, Err(Error::new(Errc::InvalidArgument, missing))),
        ("shout", Json::String(" ".into()), Err(Error::new(Errc::InvalidArgument, missing))),
        ("nope", Json::Null, Err(Error::new(Errc::NotFound, "unknown tool `nope`"))),
    ] {
        assert_eq!(call(&tools, CallCtx { session_id: "s".into(), ..Default::default() }, tool, args).await, want);
    }
}
