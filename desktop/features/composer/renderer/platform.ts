export function harnessConfigLocation(platform: string) {
  if (platform.startsWith('Win')) {
    return 'Use %XDG_DATA_HOME%\\omgui\\config.toml if XDG_DATA_HOME is an absolute path. Otherwise use .local\\share\\omgui\\config.toml under HOME (if set) or your user profile. If no home is available, OMGUI uses omgui\\config.toml under an absolute APPDATA or the system temporary folder.';
  }
  return 'Use $XDG_DATA_HOME/omgui/config.toml if XDG_DATA_HOME is an absolute path, otherwise ~/.local/share/omgui/config.toml. If no home is available, OMGUI uses omgui/config.toml under an absolute APPDATA or the system temporary folder.';
}
