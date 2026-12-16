import {readFileSync} from 'node:fs';

export function queueSettings() {
  return readFileSync(new URL('./settings.sh', import.meta.url), 'utf8');
}
