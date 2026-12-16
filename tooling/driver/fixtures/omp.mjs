import {appendFile} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';
import {protocolLog} from './codex.mjs';

export const model = {provider: 'fixture', id: 'orchard', name: 'Orchard model'};

export async function catalog() {
  const args = process.argv.slice(2);
  const root = process.env.OMGUI_SMOKE_ROOT;
  if (args[0] === 'config' && args[1] === 'path') return console.log(join(root, 'home'));
  if (args.join(' ') === 'usage --history --days 1 --json') return console.log('{"entries":[]}');
  if (args.includes('--version')) return console.log('omp 19.4.4');
  if (!args.includes('--no-session')) {
    await appendFile(protocolLog(root), JSON.stringify({event: 'harness-launch', args}) + '\n');
    throw new Error(`Unexpected OMP session: ${args.join(' ')}`);
  }
  const emit = frame => console.log(JSON.stringify(frame));
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  const responses = {
    negotiate_protocol: {protocolVersion: 2},
    get_available_models: {models: [model]},
    get_model_picker: {rows: [{...model, current: true}], total: 1},
    get_state: {sessionId: 'model-probe', model, isStreaming: false},
    get_login_providers: {providers: [{id: model.provider, name: 'Fixture', available: true, authenticated: true}]},
  };
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {id, type} = JSON.parse(line);
    emit({type: 'response', id, command: type, success: Object.hasOwn(responses, type), data: responses[type]});
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await catalog();
