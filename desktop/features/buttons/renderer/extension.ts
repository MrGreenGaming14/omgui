import {ExtensionRegistry, type Capability, type ExtensionManifest} from '../../extensions/shared/api';
import type {ActiveProfile, ProfileButton} from '../../profiles/shared/api';

const owner = 'profile-buttons';
const surfaces = ['chat', 'composer', 'buttons'];
export function buttonCommand(id: string) { return `${owner}.${id}`; }

// One registry per loaded profile. Replacing the profile drops its command
// bindings as a unit, without mutating saved bars, shortcuts or guarded steps.
export function buttonExtension(profile: Pick<ActiveProfile, 'origin' | 'buttons' | 'slug'>) {
  const bindings = new Map<string, ProfileButton>();
  const permissions = new Set<Capability>(['commands.register']);
  for (const button of profile.buttons) {
    if (button.legacy !== null) continue;
    const name = buttonCommand(button.id);
    if (bindings.has(name)) throw new Error(`Duplicate button command: ${name}`);
    bindings.set(name, button);
    for (const action of button.actions) {
      if (action.kind === 'shell') permissions.add('exec.gated');
      if (action.kind === 'prompt') permissions.add('sessions.send');
    }
  }
  const manifest: ExtensionManifest = {
    manifest: 1, id: owner, version: '1.0.0', title: 'Profile buttons', trust: profile.origin,
    enabledByDefault: true, permissions: [...permissions], entry: {runtime: 'js', main: 'profile.toml'},
    contributes: {
      commands: Array.from(bindings, ([name, button]) => ({name, match: 'slash', description: button.label})),
      gatedActions: Array.from(bindings.keys(), action => ({action, tiles: [], surfaces})),
    },
  };
  const registry = new ExtensionRegistry();
  registry.register(manifest, surfaces);
  return {
    manifest,
    // prepare is the existing gesture-checked profilesPrepareButton IPC. It
    // resolves the plan again from disk, never from a renderer action payload.
    dispatch<T>(name: string, prepare: (slug: string, id: string) => T): T {
      const button = bindings.get(name);
      if (!button || !registry.isGatedAction(name)) throw new Error(`Unavailable button command: ${name}`);
      return prepare(profile.slug, button.id);
    },
  };
}
