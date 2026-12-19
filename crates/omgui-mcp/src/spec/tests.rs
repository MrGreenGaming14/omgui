use super::*;

#[test]
fn command_lines_parse() {
    let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>();
    for (line, command, args, vars) in [
        (r#"TOKEN=a\ b DEBUG=1 npx -y "@scope/server name" --dir='/tmp/x y'"#, "npx", &["-y", "@scope/server name", "--dir=/tmp/x y"][..], env(&[("TOKEN", "a b"), ("DEBUG", "1")])),
        ("server KEY=value", "server", &["KEY=value"][..], env(&[])),
    ] {
        let want = McpTransport::Stdio { command: command.to_owned(), args: args.iter().map(|a| (*a).to_owned()).collect(), env: vars };
        assert_eq!(parse_command(line).unwrap(), want);
    }
    for (line, want) in [("  ", "empty"), ("A=1", "empty"), ("npx 'open", "unclosed")] {
        assert!(parse_command(line).unwrap_err().message.contains(want), "{line}");
    }
}

#[test]
fn urls_headers_and_names_are_checked() {
    assert!(http("https://mcp.example.com/mcp", []).is_ok());
    for (url, header, want) in [("ftp://example.com", "X", "scheme"), ("not a url", "X", "usable"), ("http://h/mcp", "Mcp-Session-Id", "can't be overridden"), ("http://h/mcp", "Bad Header", "valid HTTP header")] {
        let e = http(url, [(header.to_owned(), "x".to_owned())]).unwrap_err();
        assert!(e.code == Errc::InvalidArgument && e.message.contains(want), "{e}", e = e.message);
    }
    assert_eq!(parse_header("Authorization:  Bearer abc ").unwrap(), ("Authorization".to_owned(), "Bearer abc".to_owned()));
    assert!(parse_header("no colon").is_err());
    for (name, ok) in [("hub-mcp_2.0", true), ("", false), ("has space", false), ("a/b", false)] {
        assert_eq!(validate_name(name).is_ok(), ok, "{name}");
    }
    assert!(ServerSpec::new("fs", parse_command("mcp-fs /tmp").unwrap()).is_ok());
    assert!(ServerSpec::new("fs", McpTransport::Stdio { command: " ".into(), args: Vec::new(), env: BTreeMap::new() }).is_err());
}
