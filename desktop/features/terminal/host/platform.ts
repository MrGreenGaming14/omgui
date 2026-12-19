import {spawn, type ChildProcess, type ChildProcessWithoutNullStreams} from 'node:child_process';
import {once} from 'node:events';
import {constants} from 'node:fs';
import {open, type FileHandle} from 'node:fs/promises';
import type {Readable} from 'node:stream';
import {finished} from 'node:stream/promises';

export const supportsProjectTerminals = process.platform === 'linux' || process.platform === 'darwin';

const directoryFlags = constants.O_RDONLY | constants.O_DIRECTORY;
const noSymlinksInPath = 0x20000000;
const pinnedDirectoryGuard = [
  'a=$(/usr/bin/stat -f %d:%i . 2>/dev/null) && b=$(/usr/bin/stat -f %d:%i <&3 2>/dev/null) && [ -n "$a" ] && [ "$a" = "$b" ] || exit 125',
  'printf ok >&4',
  'exec 3<&- 4>&-',
  'exec /bin/sh -s',
].join('\n');

export async function openProjectRoot(root: string): Promise<FileHandle> {
  if (process.platform === 'darwin') return open(root, directoryFlags | noSymlinksInPath);
  const flags = directoryFlags | constants.O_NOFOLLOW;
  let current = await open('/', flags);
  try {
    for (const component of root.slice(1).split('/')) {
      if (!component) continue;
      const parent = current;
      current = await open(`/proc/self/fd/${parent.fd}/${component}`, flags);
      await parent.close();
    }
    return current;
  } catch (error) {
    await current.close();
    throw error;
  }
}

export function terminateTree(child: ChildProcess) {
  if (child.pid === undefined) return;
  try { process.kill(-child.pid, 'SIGKILL'); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ESRCH') child.kill('SIGKILL'); }
}

function discard(child: ChildProcess) {
  child.on('error', () => {});
  terminateTree(child);
  for (const stream of child.stdio) stream?.destroy();
}

async function readiness(pipe: Readable, signal: AbortSignal) {
  let reply = '';
  pipe.setEncoding('utf8').on('data', (chunk: string) => { reply += chunk; });
  await finished(pipe, {signal});
  return reply;
}

export async function startProjectShell(root: string, directory: FileHandle, env: NodeJS.ProcessEnv, signal: AbortSignal) {
  if (signal.aborted || directory.fd < 3) return undefined;
  const pinnedByGuard = process.platform === 'darwin';
  const child = pinnedByGuard
    ? spawn('/bin/sh', ['-c', pinnedDirectoryGuard], {cwd: root, detached: true, env, stdio: ['pipe', 'pipe', 'pipe', directory.fd, 'pipe']})
    : spawn('/bin/sh', ['-s'], {cwd: `/proc/self/fd/${directory.fd}`, detached: true, env, stdio: 'pipe'});
  try {
    await once(child, 'spawn', {signal});
    const refused = pinnedByGuard && await readiness(child.stdio[4] as Readable, signal) !== 'ok';
    if (refused || signal.aborted) {
      discard(child);
      return undefined;
    }
    return child as ChildProcessWithoutNullStreams;
  } catch (error) {
    discard(child);
    if (signal.aborted) return undefined;
    throw error;
  }
}
