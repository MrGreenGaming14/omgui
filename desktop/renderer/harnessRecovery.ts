import type {HarnessChoice} from '../shared/api';

interface Recovery {
  label: string;
  reason: string;
  action: string;
  executableKey?: string;
}

const cli: Record<string, {label: string; program: string}> = {
  omp: {label: 'omp', program: 'omp'},
  'claude-code': {label: 'Claude Code', program: 'claude'},
  codex: {label: 'Codex', program: 'codex'},
  antigravity: {label: 'Antigravity', program: 'agy'},
};

export function harnessRecovery(choices: readonly HarnessChoice[]): Map<string, Recovery> {
  const rows = new Map<string, Recovery>();
  for (const {id, unavailableReason} of choices) {
    if (unavailableReason === null) continue;
    // The native desktop has an executable editor; Electron's settings don't.
    const reason = unavailableReason
      .replace(/ Install (?:it|Claude Code) or select its executable in Harness settings\.$/, '')
      .replace(/ or select a newer executable in Harness settings\.$/, '.');
    const tool = Object.hasOwn(cli, id) ? cli[id] : undefined;
    if (tool) {
      rows.set(id, {label: tool.label, reason, executableKey: id,
        action: `Install or update ${tool.label} and make sure ${tool.program} is on OMGUI’s PATH, or correct its executable override in config.toml.`});
    } else if (id === 'omp2') {
      const incompatible = reason.includes("doesn't stream omp2's DOM") || reason.includes('Unknown command: set_dom_subscription');
      const useOmp = incompatible && choices.some(row => row.id === 'omp' && row.unavailableReason === null);
      rows.set(id, {label: 'omp2', reason, executableKey: id,
        action: 'omp2 requires an omp build that supports DOM streaming. If you have a compatible build, put it on OMGUI’s PATH or set its executable override in config.toml.'
          + (useOmp ? ' Choose regular omp in the meantime.' : '')});
    } else if (id === 'opencode') {
      rows.set(id, {label: 'OpenCode', reason, action: 'Install OpenCode if needed, then start or restart its server with `opencode serve`.'});
    } else if (id === 'acp') {
      rows.set(id, {label: 'ACP', reason, executableKey: id,
        action: 'Install OpenCode or Gemini CLI as an ACP agent and put opencode or gemini on OMGUI’s PATH, or set the ACP executable override in config.toml.'});
    } else {
      rows.set(id, {label: id, reason, action: 'Check this harness’s installation or connection, then retry.'});
    }
  }
  return rows;
}

export function harnessConfigLocation(platform: string) {
  // Match the Electron host’s data directory precedence without exposing the user's environment.
  if (platform.startsWith('Win')) {
    return 'Use %XDG_DATA_HOME%\\omgui\\config.toml if XDG_DATA_HOME is an absolute path. Otherwise use .local\\share\\omgui\\config.toml under HOME (if set) or your user profile. If no home is available, OMGUI uses omgui\\config.toml under an absolute APPDATA or the system temporary folder.';
  }
  return 'Use $XDG_DATA_HOME/omgui/config.toml if XDG_DATA_HOME is an absolute path, otherwise ~/.local/share/omgui/config.toml. If no home is available, OMGUI uses omgui/config.toml under an absolute APPDATA or the system temporary folder.';
}
