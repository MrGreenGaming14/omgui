use super::{Appearance, ConfigStore, Profile, ProfileStore};
use omgui_settings_api::mcp::{McpServer, McpStore};
use omgui_settings_api::theme::{ThemeCodec, ThemeConfig};
use omgui_util_api::error::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml::Table;

impl McpStore for ConfigStore {
    fn load_servers(&self) -> Result<BTreeMap<String, McpServer>> {
        Ok(self.load()?.mcp_servers)
    }

    fn save_servers(&self, servers: BTreeMap<String, McpServer>) -> Result<()> {
        self.edit(|config| config.mcp_servers = servers)
    }
}

pub struct ThemePreferences;

impl ThemeCodec<Table> for ThemePreferences {
    type Profile = Profile;

    fn config_path(&self, data: &Path) -> PathBuf { ConfigStore::in_dir(data).path }

    fn config(&self, bytes: Option<&[u8]>) -> Result<ThemeConfig<Table>> {
        let Some(bytes) = bytes else { return Ok(ThemeConfig::default()) };
        let config = ConfigStore::decode(bytes)?;
        Ok(ThemeConfig { profile: config.profile, legacy_theme: config.legacy_theme, color_scheme: config.color_scheme })
    }

    fn profile_path(&self, root: PathBuf, slug: &str) -> PathBuf { ProfileStore::new(root).path(slug) }

    fn seed(&self, appearance: Appearance, fresh: bool) -> Profile { Profile::new(appearance, fresh) }

    fn decode(&self, bytes: &[u8]) -> Result<(Profile, Vec<String>)> { ProfileStore::decode(bytes) }

    fn appearance(&self, profile: Profile) -> (String, Appearance) { (profile.name, profile.appearance) }
}
