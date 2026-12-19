use super::{CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, CHAT_TEXT_SIZE_MAX, CHAT_TEXT_SIZE_MIN, CHAT_TEXT_SIZE_STEP, Config, DecisionDefault, JAM_MAX_DEPTH, JamSettings, Relay, invalid, valid_chat_text_size};
use crate::models::selector::{Selector, THINKING_LEVELS};
use omgui_settings_api::JamOverrides;
use omgui_util_api::error::Result;
use omgui_util_api::text::is_http_url;
use omgui_contracts_account::McpTransport;
use omgui_core_api::answer;
use std::path::{Component, Path, PathBuf};

type Check = std::result::Result<(), (String, String)>;

struct Rule {
    key: &'static str,
    check: fn(&Config) -> Check,
}

fn when(bad: bool, reason: impl Into<String>) -> Check {
    if bad { Err((String::new(), reason.into())) } else { Ok(()) }
}

fn each<K: AsRef<str>, T, R: Into<String>>(map: impl IntoIterator<Item = (K, T)>, bad: impl Fn(T) -> Option<R>) -> Check {
    map.into_iter().find_map(|(k, v)| bad(v).map(|r| (k.as_ref().to_owned(), r.into()))).map_or(Ok(()), Err)
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

const PORT: &str = "must be between 1 and 65535";
const POSITIVE: &str = "must be at least 1";
const EMPTY: &str = "must not be empty";

#[rustfmt::skip]
static RULES: &[Rule] = &[
    Rule { key: "harness.default", check: |c| when(blank(&c.harness.default), "must name a harness") },
    Rule { key: "harness.executables.*", check: |c| each(&c.harness.executables, |p| p.as_os_str().is_empty().then_some(EMPTY)) },
    Rule { key: "network.port", check: |c| when(c.network.port == 0, PORT) },
    Rule { key: "network.relay", check: |c| match &c.network.relay {
        Relay::Url(url) => when(!is_http_url(url), format!("must be \"default\", \"off\" or an http(s) URL, found {url:?}")),
        _ => Ok(()),
    } },
    Rule { key: "chat_line_length", check: |c| when(c.chat_line_length.is_some_and(|l| !(CHAT_LINE_LENGTH_MIN..=CHAT_LINE_LENGTH_MAX).contains(&l)), format!("must be between {CHAT_LINE_LENGTH_MIN} and {CHAT_LINE_LENGTH_MAX}")) },
    Rule { key: "chat_text_size", check: |c| when(!valid_chat_text_size(c.chat_text_size), format!("must be a multiple of {CHAT_TEXT_SIZE_STEP} between {CHAT_TEXT_SIZE_MIN} and {CHAT_TEXT_SIZE_MAX}")) },
    Rule { key: "composer_glow.colors", check: |c| when(!c.composer_glow.valid_colors(), "must contain three #RRGGBB colors") },
    Rule { key: "network.tailscale.hostname", check: |c| when(
        c.network.tailscale.as_ref().is_some_and(|ts| !ts.hostname.is_empty() && !dns_label(&ts.hostname)),
        "must be a DNS label of at most 63 ASCII alphanumeric or hyphen characters, beginning and ending with an alphanumeric character",
    ) },
    Rule { key: "updater.check_interval_secs", check: |c| when(c.updater.check_interval_secs == 0, POSITIVE) },
    Rule { key: "unattended.*.timeout_secs", check: |c| each(unattended(c), |(d, _)| (d.timeout_secs == 0).then_some(POSITIVE)) },
    Rule { key: "unattended.*.answer", check: |c| each(unattended(c), |(d, rule)| rule.check(&d.answer).err()) },
    Rule { key: "mcp_servers", check: |c| when(c.mcp_servers.keys().any(|k| blank(k)), "server names must not be empty") },
    Rule { key: "mcp_servers.*.command", check: |c| each(&c.mcp_servers, |s| match &s.transport {
        McpTransport::Stdio { command, .. } => blank(command).then_some(EMPTY),
        McpTransport::Http { .. } => None,
    }) },
    Rule { key: "mcp_servers.*.url", check: |c| each(&c.mcp_servers, |s| match &s.transport {
        McpTransport::Http { url, .. } => (!is_http_url(url)).then(|| format!("must be an http(s) URL, found {url:?}")),
        McpTransport::Stdio { .. } => None,
    }) },
    Rule { key: "remote_hosts.*.host", check: |c| each(&c.remote_hosts, |h| blank(&h.host).then_some(EMPTY)) },
    Rule { key: "remote_hosts.*.port", check: |c| each(&c.remote_hosts, |h| (h.port == Some(0)).then_some(PORT)) },
    Rule { key: "remote_hosts.*.allowed_paths", check: |c| each(&c.remote_hosts, |h| {
        let bad = h.allowed_paths.iter().find(|p| !p.starts_with('/') || p.split('/').any(|part| part == ".."))?;
        Some(format!("must hold absolute paths without `..`, found {bad:?}"))
    }) },
];

fn dns_label(label: &str) -> bool {
    label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn unattended(c: &Config) -> impl Iterator<Item = (&'static str, (&DecisionDefault, AnswerRule))> {
    let u = &c.unattended;
    [
        ("approval", &u.approval, AnswerRule::OneOf(&[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY])),
        ("question", &u.question, AnswerRule::NonEmpty),
        ("plan", &u.plan, AnswerRule::OneOf(&[answer::APPROVE, answer::REJECT])),
        ("form", &u.form, AnswerRule::JsonObject),
    ]
    .into_iter()
    .filter_map(|(kind, default, rule)| Some((kind, (default.as_ref()?, rule))))
}

enum AnswerRule {
    OneOf(&'static [&'static str]),
    NonEmpty,
    JsonObject,
}

impl AnswerRule {
    fn check(&self, answer: &str) -> std::result::Result<(), String> {
        match self {
            Self::OneOf(allowed) if !allowed.contains(&answer) => {
                Err(format!("must be one of {}, found {answer:?}", allowed.join(", ")))
            }
            Self::NonEmpty if blank(answer) => Err(EMPTY.to_owned()),
            Self::JsonObject => serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(answer)
                .map(drop)
                .map_err(|e| format!("must be a JSON object: {e}")),
            _ => Ok(()),
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        RULES.iter().try_for_each(|rule| {
            (rule.check)(self).map_err(|(name, reason)| invalid(rule.key.replacen('*', &name, 1), reason))
        })?;
        self.jam.validate()
    }
}

impl JamSettings {
    pub fn validate(&self) -> Result<()> {
        JamCheck {
            project_dir: Some(&self.project_dir),
            graph_dirs: Some(&self.graph_dirs),
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            program_timeout_secs: Some(self.program_timeout_secs),
            concurrency: self.concurrency,
            max_live: self.max_live,
            max_depth: Some(self.max_depth),
            digest_items: Some(self.digest_items),
            digest_interval_secs: Some(self.digest_interval_secs),
            first_prompt_titles: Some(self.first_prompt_titles),
        }.validate()
    }
}

pub fn validate_jam_overrides(jam_overrides: &JamOverrides) -> Result<()> {
    JamCheck {
        project_dir: jam_overrides.project_dir.as_deref(),
        graph_dirs: jam_overrides.graph_dirs.as_deref(),
        model: jam_overrides.model.as_deref(),
        effort: jam_overrides.effort.as_deref(),
        program_timeout_secs: jam_overrides.program_timeout_secs,
        concurrency: jam_overrides.concurrency,
        max_live: jam_overrides.max_live,
        max_depth: jam_overrides.max_depth,
        digest_items: jam_overrides.digest_items,
        digest_interval_secs: jam_overrides.digest_interval_secs,
        first_prompt_titles: jam_overrides.first_prompt_titles,
    }.validate()
}

struct JamCheck<'a> {
    project_dir: Option<&'a Path>,
    graph_dirs: Option<&'a [PathBuf]>,
    model: Option<&'a str>,
    effort: Option<&'a str>,
    program_timeout_secs: Option<u64>,
    concurrency: Option<usize>,
    max_live: Option<usize>,
    max_depth: Option<usize>,
    digest_items: Option<usize>,
    digest_interval_secs: Option<u64>,
    first_prompt_titles: Option<usize>,
}

impl JamCheck<'_> {
    fn validate(self) -> Result<()> {
        if self.project_dir.is_some_and(|path| {
            path.as_os_str().is_empty() || !path.components().all(|part| matches!(part, Component::CurDir | Component::Normal(_)))
        }) {
            return Err(invalid("jam.project_dir", "must be a non-empty project-relative path without `..`"));
        }
        for (i, path) in self.graph_dirs.into_iter().flatten().enumerate() {
            if !path.is_absolute() && path.strip_prefix("~").is_err() {
                return Err(invalid(format!("jam.graph_dirs[{i}]"), "must be an absolute path or start with `~/`"));
            }
        }
        if let Some(model) = self.model {
            Selector::parse(model).map_err(|error| invalid("jam.model", error.message))?;
        }
        if let Some(effort) = self.effort
            && !THINKING_LEVELS.contains(&effort)
        {
            return Err(invalid("jam.effort", format!("unknown thinking level `{effort}`")));
        }
        if self.program_timeout_secs.is_some_and(|n| n == 0 || n > u64::MAX / 1000) {
            return Err(invalid("jam.program_timeout_secs", "must be a positive timeout in seconds representable in milliseconds"));
        }
        if self.digest_interval_secs.is_some_and(|n| !(1..=86_400).contains(&n)) {
            return Err(invalid("jam.digest_interval_secs", "must be between 1 and 86400"));
        }
        for (key, n) in [("jam.concurrency", self.concurrency), ("jam.max_live", self.max_live)] {
            if n == Some(0) {
                return Err(invalid(key, POSITIVE));
            }
        }
        for (key, n, min, max) in [
            ("jam.max_depth", self.max_depth, 1, JAM_MAX_DEPTH),
            ("jam.digest_items", self.digest_items, 1, 50),
            ("jam.first_prompt_titles", self.first_prompt_titles, 0, 100),
        ] {
            if n.is_some_and(|n| !(min..=max).contains(&n)) {
                return Err(invalid(key, format!("must be between {min} and {max}")));
            }
        }
        Ok(())
    }
}
