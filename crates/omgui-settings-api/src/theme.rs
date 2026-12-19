use omgui_util_api::error::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub fn valid_control_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul",
    "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

pub fn reserved_device_name(stem: &str) -> bool {
    RESERVED.iter().any(|name| stem.eq_ignore_ascii_case(name))
}

pub fn valid_slug(slug: &str) -> bool {
    valid_control_id(slug) && !reserved_device_name(slug)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme { Light, Dark }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThemeRef(pub String);

impl ThemeRef {
    pub const SYSTEM: &str = "system";
    pub const AURORA_GLASS: &str = "omgui-aurora-glass";
    pub fn as_str(&self) -> &str { &self.0 }
}

impl Default for ThemeRef {
    fn default() -> Self { Self(Self::SYSTEM.to_owned()) }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "AppearanceRepr<T>", into = "AppearanceRepr<T>", bound(
    serialize = "T: Serialize + Clone + Default + PartialEq",
    deserialize = "T: Deserialize<'de> + Default"
))]
pub struct Appearance<T> {
    pub theme: ThemeRef,
    pub overrides: T,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum AppearanceRepr<T> {
    Name(ThemeRef),
    Table {
        #[serde(default)]
        name: ThemeRef,
        #[serde(flatten)]
        overrides: T,
    },
}

impl<T: Default> From<AppearanceRepr<T>> for Appearance<T> {
    fn from(repr: AppearanceRepr<T>) -> Self {
        match repr {
            AppearanceRepr::Name(theme) => Self { theme, overrides: T::default() },
            AppearanceRepr::Table { name, overrides } => Self { theme: name, overrides },
        }
    }
}

impl<T: Default + PartialEq> From<Appearance<T>> for AppearanceRepr<T> {
    fn from(a: Appearance<T>) -> Self {
        if a.overrides == T::default() { Self::Name(a.theme) } else { Self::Table { name: a.theme, overrides: a.overrides } }
    }
}

pub struct ThemeConfig<T> {
    pub profile: String,
    pub legacy_theme: Option<Appearance<T>>,
    pub color_scheme: Option<ColorScheme>,
}

pub const DEFAULT_PROFILE: &str = "default";

impl<T> Default for ThemeConfig<T> {
    fn default() -> Self {
        Self { profile: DEFAULT_PROFILE.into(), legacy_theme: None, color_scheme: None }
    }
}

pub trait ThemeCodec<T> {
    type Profile: Clone + Serialize;

    fn config_path(&self, data: &Path) -> PathBuf;
    fn config(&self, bytes: Option<&[u8]>) -> Result<ThemeConfig<T>>;
    fn profile_path(&self, root: PathBuf, slug: &str) -> PathBuf;
    fn seed(&self, appearance: Appearance<T>, fresh: bool) -> Self::Profile;
    fn decode(&self, bytes: &[u8]) -> Result<(Self::Profile, Vec<String>)>;
    fn appearance(&self, profile: Self::Profile) -> (String, Appearance<T>);
}
