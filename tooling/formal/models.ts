import {readdirSync} from 'node:fs';
import {join} from 'node:path';

export function models(root: string) {
  const files = new Set(readdirSync(join(root, 'formal'), {withFileTypes: true})
    .filter(entry => entry.isFile()).map(entry => entry.name).sort());
  const inputs: {id: string; file: string; config?: string}[] = [];
  for (const name of files) {
    const match = /^(.+)\.(lean|tla|cfg)$/.exec(name);
    if (!match) continue;
    const [, base, kind] = match;
    if (kind !== 'lean') {
      const required = `${base}.${kind === 'cfg' ? 'tla' : 'cfg'}`;
      if (!files.has(required)) throw new Error(`formal/${name} requires formal/${required}`);
      if (kind === 'cfg') continue;
    }
    const id = `formal.${base.toLowerCase()}-${kind}`;
    const file = `formal/${name}`;
    inputs.push(kind === 'lean' ? {id, file} : {id, file, config: `formal/${base}.cfg`});
  }
  return inputs;
}
