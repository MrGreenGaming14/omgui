use super::models_yml::{ApiKeySetting, ModelsYml};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    ConfigEnvironment(String),
    SecretCommand,
    ConfigEntry,
    Environment(String),
    NotConfigured,
}

impl KeySource {
    pub fn configured_via(&self) -> Option<String> {
        match self {
            KeySource::ConfigEnvironment(name) => Some(format!("{name} (models.yml)")),
            KeySource::SecretCommand => Some("a secret command (models.yml)".to_owned()),
            KeySource::ConfigEntry => Some("models.yml".to_owned()),
            KeySource::Environment(name) => Some(name.clone()),
            KeySource::NotConfigured => None,
        }
    }
}

pub fn env_present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

pub fn credential_source(models: &ModelsYml, provider: &str, environment_names: &[&str], has_env: &dyn Fn(&str) -> bool) -> KeySource {
    match models.provider(provider).and_then(|p| p.api_key) {
        Some(ApiKeySetting::EnvVar(name)) => KeySource::ConfigEnvironment(name),
        Some(ApiKeySetting::Command) => KeySource::SecretCommand,
        Some(ApiKeySetting::Literal) => KeySource::ConfigEntry,
        None => environment_names.iter().find(|name| has_env(name)).map_or(KeySource::NotConfigured, |name| KeySource::Environment((*name).to_owned())),
    }
}

pub fn key_instructions(provider: &str, source: &KeySource, environment_names: &[&str]) -> String {
    match source {
        KeySource::SecretCommand => "Configured through an omp models.yml secret command. Manage the credential with the command's own secret manager; omp runs it when making a request.".into(),
        KeySource::ConfigEnvironment(name) => format!("Configured through models.yml: set {name} in your shell or an omp .env file before starting omp."),
        KeySource::ConfigEntry => "Configured in omp models.yml. For safer storage, replace the inline value with an environment variable name or a !secret command.".into(),
        KeySource::Environment(name) => format!("Configured through {name}. Manage it in your shell or an omp .env file; restart omp to pick up changes."),
        KeySource::NotConfigured if !environment_names.is_empty() => format!("Set {} in your shell or an omp .env file, or configure providers.{provider}.apiKey in omp models.yml as an environment variable name or !secret command. Never paste a key into this app.", environment_names.join(" or ")),
        KeySource::NotConfigured => format!("Use omp's own login or configure providers.{provider}.apiKey in omp models.yml as an environment variable name or !secret command. Never paste a key into this app."),
    }
}

#[rustfmt::skip]
static BUILTIN_KEYS: &[(&str, bool, &[&str])] = &[
    ("anthropic", true, &["ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]), ("openai", true, &["OPENAI_API_KEY"]), ("openai-codex", false, &["OPENAI_CODEX_OAUTH_TOKEN"]),
    ("google", true, &["GEMINI_API_KEY"]), ("groq", true, &["GROQ_API_KEY"]), ("openrouter", true, &["OPENROUTER_API_KEY"]), ("mistral", true, &["MISTRAL_API_KEY"]),
    ("xai", true, &["XAI_API_KEY"]), ("deepseek", true, &["DEEPSEEK_API_KEY"]), ("together", true, &["TOGETHER_API_KEY"]), ("fireworks", true, &["FIREWORKS_API_KEY"]),
    ("cerebras", true, &["CEREBRAS_API_KEY"]), ("ollama", false, &["OLLAMA_API_KEY"]), ("lm-studio", false, &["LM_STUDIO_API_KEY"]), ("llama.cpp", false, &["LLAMA_CPP_API_KEY"]),
    ("litellm", false, &["LITELLM_API_KEY"]), ("bifrost", false, &["BIFROST_API_KEY"]), ("typesafe", false, &["TYPESAFE_API_KEY"]), ("azure", true, &["AZURE_OPENAI_API_KEY"]),
    ("github-copilot", false, &["COPILOT_GITHUB_TOKEN"]), ("cursor", false, &["CURSOR_ACCESS_TOKEN"]), ("zai", false, &["ZAI_API_KEY"]),
    ("moonshot", true, &["MOONSHOT_API_KEY"]), ("kimi-code", true, &["KIMI_API_KEY"]), ("kimi-code-global", true, &["KIMI_CODE_GLOBAL_API_KEY"]), ("minimax", false, &["MINIMAX_API_KEY"]), ("huggingface", false, &["HUGGINGFACE_HUB_TOKEN", "HF_TOKEN"]),
    ("amazon-bedrock", true, &["AWS_BEARER_TOKEN_BEDROCK"]), ("google-vertex", true, &["GOOGLE_CLOUD_API_KEY"]),
];

pub fn builtin_environment_names(provider: &str) -> &'static [&'static str] {
    BUILTIN_KEYS.iter().find(|(id, ..)| *id == provider).map(|&(_, _, names)| names).unwrap_or_default()
}

pub fn listed_builtins() -> impl Iterator<Item = &'static str> {
    BUILTIN_KEYS.iter().filter(|(_, listed, _)| *listed).map(|&(id, ..)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_sources_never_carry_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.yml");
        std::fs::write(&path, "providers:\n  gw:\n    apiKey: sk-supersecret\n  px:\n    apiKey: '!op read x'\n  ev:\n    apiKey: GW_KEY\n").unwrap();
        let models = ModelsYml::load(&path).unwrap();
        let env = |name: &str| name == "OPENAI_API_KEY";
        let environment = |name: &str| KeySource::Environment(name.into());
        for (provider, expected) in [("gw", KeySource::ConfigEntry), ("px", KeySource::SecretCommand), ("openai", environment("OPENAI_API_KEY")), ("groq", KeySource::NotConfigured)] {
            assert_eq!(credential_source(&models, provider, builtin_environment_names(provider), &env), expected, "{provider}");
        }
        assert_eq!(credential_source(&models, "ev", &[], &env), KeySource::ConfigEnvironment("GW_KEY".into()));
    }
}
