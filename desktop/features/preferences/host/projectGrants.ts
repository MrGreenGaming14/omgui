import {randomUUID} from 'node:crypto';
import type {PreferencesProject} from '../shared/preferences';

export function projectGrants<Owner extends object>() {
  const grants = new WeakMap<Owner, {paths: Map<string, string>; last: string}>();
  return {
    grant(owner: Owner, label: string): PreferencesProject {
      const token = randomUUID();
      const paths = grants.get(owner)?.paths ?? new Map<string, string>();
      paths.set(token, label);
      grants.set(owner, {paths, last: label});
      return {token, label};
    },
    lastFolder: (owner: Owner) => grants.get(owner)?.last,
    projectPath(owner: Owner, token: string | null) {
      if (token === null) return null;
      const path = grants.get(owner)?.paths.get(token);
      if (path === undefined) throw new Error('Choose the project folder again');
      return path;
    },
  };
}
