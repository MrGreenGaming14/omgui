use super::page::{self, Draft};
use loa_mcp::{StdioSpec, Transport};

#[test]
fn server_and_host_forms_save_domain_specs() {
    let mut server = Draft::new(true);
    server.values.insert("name", "tools".into());
    for (http, key, value, error) in [
        (false, "command", "FOO=bar tool 'one two'", None),
        (false, "command", "FOO=bar", Some("the command line is empty")),
        (true, "url", "https://localhost:445/mcp", None),
        (true, "url", "file:///local", Some("the scheme must be http or https")),
    ] {
        server.http = http;
        server.values.insert(key, value.into());
        match page::server_spec(&server, std::iter::empty::<&str>()) {
            Err(errors) => assert!(errors.get(key).zip(error).is_some_and(|(message, expected)| message.ends_with(expected))),
            Ok(spec) => {
                assert!(error.is_none());
                match spec.transport {
                    Transport::Stdio(StdioSpec { command, args, env, .. }) => assert_eq!((command.as_str(), args[0].as_str(), env["FOO"].as_str()), ("tool", "one two", "bar")),
                    Transport::Http(spec) => assert_eq!(spec.url, value),
                }
            }
        }
    }
    let mut host = Draft::new(false);
    host.values.extend([("alias", "build".into()), ("hostname", "build.internal".into()), ("port", "2222".into())]);
    let (alias, saved) = page::host(&host, &Default::default()).unwrap();
    assert_eq!((alias.as_str(), saved.host.as_str(), saved.port), ("build", "build.internal", Some(2222)));
    assert!(saved.read_only && !saved.commands && !saved.auto_approve && saved.allowed_paths.is_empty());
    let mut limits = super::Limits { alias, host: saved, path: " /srv ".into(), error: None };
    page::add_path(&mut limits);
    assert_eq!(limits.host.allowed_paths, ["/srv"]);
    limits.path = "/srv".into();
    page::add_path(&mut limits);
    assert_eq!(limits.error, Some("path is already allowed"));
}
