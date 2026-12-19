use super::*;
use omgui_account_api::ports::AccountFuture;
use omgui_settings_api::validation::ValidationFuture;

struct InventoryRpc { discovery_fails: bool }

impl OmpRpc<Extra> for InventoryRpc {
    fn invalidate_catalog(&self) -> AccountFuture<'_, ()> { Box::pin(async move { unreachable!() }) }

    fn get_login_providers(&self) -> AccountFuture<'_, Result<Vec<LoginProvider>>> {
        Box::pin(async move {
            if self.discovery_fails {
                return fail(Errc::Io, "synthetic discovery failure");
            }
            let provider = |id: &str, name: &str, authenticated| LoginProvider { id: id.into(), name: name.into(), available: false, authenticated };
            Ok(vec![provider("failing", "Failing", true), provider("anthropic", "Anthropic", true), provider("signed-out", "Signed out", false)])
        })
    }

    fn get_logout_accounts<'a>(&'a self, provider_id: &'a str) -> AccountFuture<'a, Result<Vec<rpc::LogoutAccount>>> {
        Box::pin(async move {
            let account = |credential_id, provider: &str, label: &str, kind: &str, active| {
                rpc::LogoutAccount { credential_id, provider: provider.into(), label: label.into(), detail: "not an account label".into(), kind: kind.into(), active }
            };
            match provider_id {
                "failing" => fail(Errc::Io, "synthetic account lookup failure"),
                "anthropic" => Ok(vec![
                    account(7, "anthropic", "alice@example.org", "oauth", true),
                    account(8, "anthropic", "bob@example.org", "oauth", false),
                    account(9, "anthropic", "", "oauth", false),
                    account(10, "anthropic", "API credential", "api_key", true),
                    account(11, "other", "incorrect provider", "oauth", true),
                ]),
                "signed-out" => Ok(vec![account(12, "signed-out", "unavailable account", "oauth", true)]),
                _ => unreachable!(),
            }
        })
    }

    fn get_available_models(&self) -> AccountFuture<'_, Result<Vec<RpcModel>>> { Box::pin(async move { unreachable!() }) }
    fn model_efforts(&self) -> AccountFuture<'_, Result<std::collections::BTreeMap<String, Vec<String>>>> { Box::pin(async move { unreachable!() }) }
    fn logout<'a>(&'a self, _: &'a str, _: i64) -> AccountFuture<'a, Result<Option<String>>> { Box::pin(async move { unreachable!() }) }
}

struct InventoryHarness(&'static str, &'static str, SignInState);

impl HarnessAccount<Login> for InventoryHarness {
    fn id(&self) -> &'static str { self.0 }
    fn name(&self) -> &'static str { self.1 }
    fn sign_in_state(&self) -> AccountFuture<'_, SignInState> { Box::pin(async move { self.2.clone() }) }
    fn login(&self, _: LoginKind) -> Result<Box<Login>> { unreachable!() }
    fn logout_command(&self) -> Option<CommandSpec> { unreachable!() }
    fn efforts(&self) -> &'static [&'static str] { unreachable!() }
    fn config_path(&self) -> Option<std::path::PathBuf> { unreachable!() }
    fn read_model(&self) -> Result<omgui_account_api::ModelSettings> { unreachable!() }
    fn write_model(&self, _: &omgui_account_api::ModelSettings) -> Result<()> { unreachable!() }
}

impl OmpProviderAccount<Login> for InventoryHarness {
    fn login_provider(&self, _: LoginProvider) -> Result<Box<Login>> { unreachable!() }
}

struct InventoryValidator;

impl SettingsValidator<serde_json::Value> for InventoryValidator {
    fn check_config<'a>(&'a self, _: &'a str, _: &'a [(String, serde_json::Value)]) -> ValidationFuture<'a, ()> { Box::pin(async move { unreachable!() }) }
    fn check_models<'a>(&'a self, _: &'a str) -> ValidationFuture<'a, ()> { Box::pin(async move { unreachable!() }) }
}

fn test_inventory(discovery_fails: bool, harnesses: Vec<Arc<Account>>) -> Backend {
    Backend::new(Parts {
        rpc: Arc::new(InventoryRpc { discovery_fails }),
        omp_account: Arc::new(InventoryHarness(OMP, OMP, SignInState::SignedOut)),
        validator: Arc::new(InventoryValidator),
        files: FilesSource::Fixed(OmpFiles::new("")),
        harnesses,
    })
}

#[tokio::test]
async fn subscription_inventory_includes_secondary_oauth_and_only_native_subscriptions() {
    let signed_in = |method, account: Option<&str>| SignInState::SignedIn { method, account: account.map(str::to_owned) };
    let backend = test_inventory(false, vec![
        Arc::new(InventoryHarness("unavailable", "Unavailable", SignInState::Unknown { reason: "synthetic probe failure".into() })),
        Arc::new(InventoryHarness("claude-code", "Claude Code", signed_in(SignInMethod::Subscription, Some("alice@example.org")))),
        Arc::new(InventoryHarness("api-key", "API Key", signed_in(SignInMethod::ApiKey, None))),
        Arc::new(InventoryHarness("oauth-token", "OAuth Token", signed_in(SignInMethod::OAuthToken, None))),
        Arc::new(InventoryHarness("signed-out", "Signed out", SignInState::SignedOut)),
    ]);
    let accounts = backend.subscription_accounts().await;
    let rows: Vec<_> = accounts.iter().map(|a| (a.provider.as_str(), a.service.as_str(), a.account.as_deref(), a.credential_id)).collect();
    assert_eq!(rows, [
        ("anthropic", "Anthropic", Some("alice@example.org"), Some(7)),
        ("anthropic", "Anthropic", Some("bob@example.org"), Some(8)),
        ("anthropic", "Anthropic", None, Some(9)),
        ("native:claude-code", "Claude Code (native)", Some("alice@example.org"), None),
    ]);
}

#[tokio::test]
async fn subscription_inventory_keeps_native_sign_ins_when_omp_discovery_fails() {
    let backend = test_inventory(true, vec![
        Arc::new(InventoryHarness("codex", "Codex", SignInState::SignedIn { method: SignInMethod::Subscription, account: None })),
    ]);
    assert_eq!(backend.subscription_accounts().await, [SubscriptionAccount {
        provider: "native:codex".into(), service: "Codex (native)".into(), account: None, credential_id: None,
    }]);
}

#[test]
fn settings_stamp_tracks_the_files_the_page_reads() {
    let dir = tempfile::tempdir().unwrap();
    let files = OmpFiles::new(dir.path());
    let empty = SettingsStamp::of(&files);
    assert_eq!(empty, SettingsStamp::of(&files));
    std::fs::write(files.config(), "modelRoles:\n  default: a/b\n").unwrap();
    let config = SettingsStamp::of(&files);
    assert_ne!(config, empty);
    std::fs::write(files.models(), "providers: []\n").unwrap();
    assert_ne!(SettingsStamp::of(&files), config);
}

#[test]
fn command_confirmation_identifies_the_target_when_the_cli_reports_it() {
    let command = CommandSpec::new("tool", ["logout"]);
    let identified = command_credential(Some("alice@example.org"), &command);
    assert_eq!(identified.label, "alice@example.org");
    assert_eq!(identified.detail, "The account is checked again before running `tool logout`.");
    let current = command_credential(None, &command);
    assert_eq!(current.label, "Current CLI account");
    assert_eq!(current.detail, "`tool logout` signs out whichever account is active when it runs.");
}

#[test]
fn roles_resolve_through_aliases_and_fallbacks_to_available_models() {
    let model = |provider: &str, id: &str| -> RpcModel { serde_json::from_value(serde_json::json!({"id": id, "name": id, "provider": provider})).unwrap() };
    let available = [model("anthropic", "claude-x"), model("openai-codex", "gpt-y")];
    let (claude, gpt) = (ModelRef::new("anthropic", "claude-x"), ModelRef::new("openai-codex", "gpt-y"));
    let cases: [(&str, Vec<(&str, &ModelRef)>); 3] = [
        ("modelRoles:\n  smol: anthropic/claude-x:low\n  alias: '@smol'\n  missing: absent/model\n", vec![("smol", &claude), ("alias", &claude)]),
        ("modelRoles:\n  slow: absent/model,openai-codex/gpt-y\n", vec![("slow", &gpt)]),
        ("modelRoles:\n  a: '@b'\n  b: '@a'\n", vec![]),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    let names = HashMap::from([("anthropic".to_owned(), "Anthropic".to_owned())]);
    for (yaml, expected) in cases {
        std::fs::write(&path, yaml).unwrap();
        let catalog = catalog(&available, &OmpConfig::load(&path).unwrap(), &names).unwrap();
        assert_eq!([catalog.models[0].provider_name.as_str(), catalog.models[1].provider_name.as_str()], ["Anthropic", ""]);
        let roles: Vec<(&str, &ModelRef)> = catalog.roles.iter().map(|r| (r.role.as_str(), &r.model)).collect();
        assert_eq!(roles, expected, "{yaml}");
    }
}
