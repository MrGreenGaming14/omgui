use semver::Version;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "harness", rename_all = "lowercase")]
pub enum ProductKind {
    App,
    Omp,
    Harness(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "algorithm", content = "hex", rename_all = "lowercase")]
pub enum Checksum {
    Sha256(String),
    Sha512(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    TarGz,
    Zip,
    NpmTarball,
    Raw,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub name: String,
    pub url: String,
    pub size: Option<u64>,
    pub checksum: Option<Checksum>,
    pub format: ArchiveFormat,
    pub signature_url: Option<String>,
    #[serde(default)]
    pub attestation_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub product: String,
    pub version: Version,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: Option<String>,
    pub artifact: Option<Artifact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimit {
    pub remaining: u64,
    pub reset_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldUpdate {
    pub version: Version,
    pub report: GateReport,
    pub held_at_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Active {
    pub current: Version,
    pub previous: Option<Version>,
    /// The build an explicit restore displaced. A launcher running exactly this build
    /// follows the restored one, while any other newer build installed here keeps running.
    #[serde(default)]
    pub restored_from: Option<Version>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstalledStatus {
    Unknown,
    Running,
    Managed(PathBuf),
    System(PathBuf),
    Missing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    /// A build attestation from a trusted workflow covers it.
    Attested,
    /// A trusted release key signed it.
    Signed,
    Unsigned,
    /// Neither an attester nor a release key is trusted, so nothing can verify it.
    NothingTrusted,
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductStatus {
    pub id: String,
    pub label: String,
    pub kind: ProductKind,
    pub source: String,
    pub current: Option<Version>,
    pub installed: InstalledStatus,
    pub offer: Option<Release>,
    pub newest: Option<Version>,
    pub changelog: String,
    pub last_check_unix: Option<u64>,
    pub staged: Vec<Version>,
    pub active: Option<Active>,
    pub report: Option<GateReport>,
    pub held: Option<HeldUpdate>,
    pub pending_swap: Option<Version>,
    pub pin: Option<Version>,
    pub waiting_past: Option<Version>,
    pub signature: Option<SignatureStatus>,
    pub restart_required: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overview {
    pub products: Vec<ProductStatus>,
    pub github_rate_limit: Option<RateLimit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheck {
    ToolSchemas,
    SessionFormat,
    ConfigSchema,
    RpcProtocol,
    ContractTests,
    Changelog,
}

impl GateCheck {
    pub fn label(self) -> &'static str {
        match self {
            Self::ToolSchemas => "Tool schemas",
            Self::SessionFormat => "Session format version",
            Self::ConfigSchema => "Config schema",
            Self::RpcProtocol => "RPC protocol version",
            Self::ContractTests => "Adapter contract tests",
            Self::Changelog => "Changelog",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Harmful,
    /// The check failed to run; it blocks the update like a harmful one, but found nothing.
    Unrun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub check: GateCheck,
    pub verdict: Verdict,
    pub details: Vec<String>,
}

impl CheckResult {
    pub fn pass(check: GateCheck, details: Vec<String>) -> Self {
        Self { check, verdict: Verdict::Pass, details }
    }

    pub fn harmful(check: GateCheck, details: Vec<String>) -> Self {
        Self { check, verdict: Verdict::Harmful, details }
    }

    pub fn flag(check: GateCheck, details: Vec<String>) -> Self {
        if details.is_empty() { Self::pass(check, details) } else { Self::harmful(check, details) }
    }

    pub fn failed_to_run(check: GateCheck, error: impl fmt::Display) -> Self {
        Self { check, verdict: Verdict::Unrun, details: vec![format!("check could not run: {error}")] }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    pub product: String,
    pub from: Version,
    pub to: Version,
    pub checks: Vec<CheckResult>,
    /// The app build whose gate code made this report; a report from another build is stale.
    #[serde(default)]
    pub gated_by: Option<Version>,
}

impl GateReport {
    pub fn is_clean(&self) -> bool {
        self.checks.iter().all(|c| c.verdict == Verdict::Pass)
    }

    pub fn harmful(&self) -> impl Iterator<Item = &CheckResult> {
        self.checks.iter().filter(|c| c.verdict == Verdict::Harmful)
    }

    pub fn unrun(&self) -> impl Iterator<Item = &CheckResult> {
        self.checks.iter().filter(|c| c.verdict == Verdict::Unrun)
    }

    /// "2 harmful checks", "1 check that could not run", or both joined.
    pub fn summary(&self) -> String {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let (harmful, unrun) = (self.harmful().count(), self.unrun().count());
        let parts = [(harmful > 0).then(|| format!("{harmful} harmful check{}", plural(harmful))), (unrun > 0).then(|| format!("{unrun} check{} that could not run", plural(unrun)))];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" and ")
    }
}

impl fmt::Display for GateReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} {} -> {}", self.product, self.from, self.to)?;
        for check in &self.checks {
            let verdict = match check.verdict { Verdict::Pass => "pass", Verdict::Harmful => "HARMFUL", Verdict::Unrun => "COULD NOT RUN" };
            writeln!(f, "  {}: {verdict}", check.check.label())?;
            check.details.iter().try_for_each(|line| writeln!(f, "    {line}"))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldChoice {
    UpdateAnyway,
    PinCurrent,
    Wait,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub node: String,
    pub name: Option<String>,
    pub app_version: Option<Version>,
    pub alpns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Standing {
    Current,
    Behind { majors: u64, minors: u64, patches: u64 },
    Ahead,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolStatus {
    pub family: String,
    pub shared: Option<u32>,
    pub local: Option<u32>,
    pub peer: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerStanding {
    pub node: String,
    pub name: Option<String>,
    pub app_version: Option<Version>,
    pub standing: Standing,
    pub protocols: Vec<ProtocolStatus>,
    pub can_talk: bool,
}
