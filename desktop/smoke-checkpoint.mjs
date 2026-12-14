import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';

// The Electron driver releases a fixture only after observing the preceding UI state.
const marker = name => join(process.env.OMGUI_SMOKE_ROOT, name);
export const release = name => writeFile(marker(name), '');

export async function checkpoint(name) {
  const path = marker(name);
  for (let attempt = 0; !existsSync(path); attempt++) {
    assert.ok(attempt < 600, `Harness checkpoint never reached: ${name}`);
    await delay(25);
  }
}
