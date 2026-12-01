//! Where omp would read a provider's API key from, by name only: no key value passes through here.

use super::models_yml::{ApiKeySetting, ModelsYml};

/// A source omp consults for a provider key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// `models.yml` names an environment variable.
    ConfigEnvironment(String),
    /// `models.yml` runs a secret command.
    SecretCommand,
    /// `models.yml` holds an inline key, never returned.
    ConfigEntry,
    /// omp's built-in variable for the provider is set.
    Environment(String),
    NotConfigured,
}

/// Whether environment variable `name` is set and non-empty; its value never leaves here.
pub fn env_present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// The source omp would use for `provider`: `models.yml` first, then the first of `environment_names` `has_env` reports.
pub fn credential_source(models: &ModelsYml, provider: &str, environment_names: &[&str], has_env: &dyn Fn(&str) -> bool) -> KeySource {
    match models.provider(provider).and_then(|p| p.api_key) {
        Some(ApiKeySetting::EnvVar(name)) => KeySource::ConfigEnvironment(name),
        Some(ApiKeySetting::Command) => KeySource::SecretCommand,
        Some(ApiKeySetting::Literal) => KeySource::ConfigEntry,
        None => environment_names.iter().find(|name| has_env(name)).map_or(KeySource::NotConfigured, |name| KeySource::Environment((*name).to_owned())),
    }
}

/// Setup directions for `source`, without a key.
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
static BUILTIN_KEYS: &[(&str, &[&str])] = &[
    ("anthropic", &["ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]), ("openai", &["OPENAI_API_KEY"]), ("openai-codex", &["OPENAI_CODEX_OAUTH_TOKEN"]),
    ("google", &["GEMINI_API_KEY"]), ("groq", &["GROQ_API_KEY"]), ("openrouter", &["OPENROUTER_API_KEY"]), ("mistral", &["MISTRAL_API_KEY"]),
    ("xai", &["XAI_API_KEY"]), ("deepseek", &["DEEPSEEK_API_KEY"]), ("together", &["TOGETHER_API_KEY"]), ("fireworks", &["FIREWORKS_API_KEY"]),
    ("cerebras", &["CEREBRAS_API_KEY"]), ("ollama", &["OLLAMA_API_KEY"]), ("lm-studio", &["LM_STUDIO_API_KEY"]), ("llama.cpp", &["LLAMA_CPP_API_KEY"]),
    ("litellm", &["LITELLM_API_KEY"]), ("bifrost", &["BIFROST_API_KEY"]), ("typesafe", &["TYPESAFE_API_KEY"]), ("azure", &["AZURE_OPENAI_API_KEY"]),
    ("github-copilot", &["COPILOT_GITHUB_TOKEN"]), ("cursor", &["CURSOR_ACCESS_TOKEN"]), ("zai", &["ZAI_API_KEY"]),
    ("moonshot", &["MOONSHOT_API_KEY"]), ("kimi-code", &["KIMI_API_KEY"]), ("kimi-code-global", &["KIMI_CODE_GLOBAL_API_KEY"]), ("minimax", &["MINIMAX_API_KEY"]), ("huggingface", &["HUGGINGFACE_HUB_TOKEN", "HF_TOKEN"]),
    ("amazon-bedrock", &["AWS_BEARER_TOKEN_BEDROCK"]), ("google-vertex", &["GOOGLE_CLOUD_API_KEY"]),
];

/// omp's built-in key variables for `provider`, in its fallback order; empty when it has none.
pub fn builtin_environment_names(provider: &str) -> &'static [&'static str] {
    BUILTIN_KEYS.iter().find(|(id, _)| *id == provider).map(|&(_, names)| names).unwrap_or_default()
}

/// The providers with built-in key variables.
pub fn builtin_providers() -> impl Iterator<Item = &'static str> { BUILTIN_KEYS.iter().map(|&(id, _)| id) }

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
