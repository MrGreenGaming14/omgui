use omgui_contracts::harness::SessionConfig;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::LazyLock;
use url::Url;

const BASE_URL: &str = "ANTHROPIC_BASE_URL";
static VERSION_REQUIREMENT: LazyLock<Regex> = LazyLock::new(|| {
    let version = r"v?(\d+\.\d+(?:\.\d+)?(?:-[a-z0-9]+(?:[.-][a-z0-9]+)*)?)";
    Regex::new(&format!(concat!(
        r"(?ix) (?: \brequires?\s+(?:claude\s+code\s+)?version\s+",
        r"| \bminimum\s+(?:(?:required|supported)\s+)?(?:claude\s+code\s+)?version\s*(?:is\s+|:\s*)? ) {}",
        r"| \bversion\s+{}\s+is\s+required\b",
    ), version, version)).expect("Claude version requirement pattern")
});

pub(super) async fn custom_endpoint(config: &SessionConfig) -> Option<String> {
    let env = |key: &str| {
        config
            .env
            .get(key)
            .cloned()
            .or_else(|| std::env::var(key).ok())
    };
    let mut base_url = env(BASE_URL);
    let user_dir = env("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.trim().is_empty())
        .map(|dir| config.cwd.join(dir))
        .or_else(|| {
            env("HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .or_else(omgui_util::fs::home)
                .map(|home| home.join(".claude"))
        });
    let project = config.cwd.join(".claude");
    let files = user_dir
        .map(|dir| dir.join("settings.json"))
        .into_iter()
        .chain([
            project.join("settings.json"),
            project.join("settings.local.json"),
        ]);
    for path in files {
        if let Ok(contents) = tokio::fs::read(&path).await
            && let Ok(settings) = serde_json::from_slice::<Value>(&contents)
            && let Some(url) = settings["env"][BASE_URL].as_str()
        {
            base_url = Some(url.to_owned());
        }
    }
    let endpoint = Url::parse(base_url?.trim()).ok()?;
    let host = endpoint.host_str()?;
    if matches!(endpoint.scheme(), "http" | "https")
        && !host
            .trim_end_matches('.')
            .eq_ignore_ascii_case("api.anthropic.com")
    {
        Some(host.to_owned())
    } else {
        None
    }
}

pub(super) fn guidance(endpoint: Option<&str>, error: &str) -> Option<String> {
    let lower = error.to_ascii_lowercase();
    let version = VERSION_REQUIREMENT
        .captures(error)
        .and_then(|matched| matched.get(1).or_else(|| matched.get(2)));
    let requirement = version.is_some() || lower.contains("claude_code_version_too_old")
        || (lower.contains("minimum version") && lower.contains("claude update"));
    if !requirement {
        return None;
    }
    let Some(endpoint) = endpoint else {
        return Some("This Claude Code version is unsupported. Run claude update or select a newer executable in Harness settings.".into());
    };
    let description = match version {
        Some(version) => format!("requires Claude Code version {}", version.as_str()),
        None => "rejected this Claude Code version".into(),
    };
    Some(format!(
        "The custom Claude API endpoint {endpoint} {description}. Check the endpoint’s Claude Code compatibility requirements or choose another endpoint."
    ))
}
