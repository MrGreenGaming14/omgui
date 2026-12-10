import {spawn, type ChildProcessWithoutNullStreams} from 'node:child_process';
import {once} from 'node:events';
import {constants} from 'node:fs';
import {open, type FileHandle} from 'node:fs/promises';
import {isAbsolute, resolve} from 'node:path';
import {assertTerminalCommand, terminalOutputLimit, type TerminalSnapshot} from '../shared/projectTerminal';

const unavailable = () => new Error('The local project directory is unavailable.');
const notOpen = () => new Error('Terminal is not open.');
const cancelled = (): TerminalSnapshot => ({state: 'cancelled', output: '', truncated: false});

type Confirm = (root: string, signal: AbortSignal) => Promise<boolean>;

async function confirmStart(root: string, signal: AbortSignal, confirm: Confirm) {
  const listening = new AbortController();
  try {
    return await Promise.race([
      once(signal, 'abort', {signal: listening.signal}).then(() => false),
      Promise.resolve().then(() => !signal.aborted && confirm(root, signal)),
    ]);
  } finally { listening.abort(); }
}

// Each Linux lookup is relative to an already-open parent and refuses links.
// Keep the resulting descriptor open across consent and the child's chdir.
async function openLinuxRoot(root: string): Promise<FileHandle> {
  const flags = constants.O_RDONLY | constants.O_DIRECTORY | constants.O_NOFOLLOW;
  let current: FileHandle | undefined;
  try {
    current = await open('/', flags);
    for (const component of root.slice(1).split('/')) {
      if (!component) continue;
      const parent = current;
      current = await open(`/proc/self/fd/${parent.fd}/${component}`, flags);
      await parent.close();
    }
    return current;
  } catch {
    await current?.close();
    throw unavailable();
  }
}

async function checkRoot(root: string, directory: FileHandle) {
  const current = await openLinuxRoot(root);
  try {
    const [pinned, named] = await Promise.all([directory.stat({bigint: true}), current.stat({bigint: true})]);
    if (pinned.dev !== named.dev || pinned.ino !== named.ino) throw unavailable();
  } finally { await current.close(); }
}

function launchShell(directory: FileHandle) {
  // Don't copy startup hooks, exported functions, loader settings, or app secrets into the shell.
  const env: NodeJS.ProcessEnv = {TERM: 'dumb'};
  for (const name of ['HOME', 'USER', 'LOGNAME', 'PATH', 'LANG', 'LANGUAGE', 'TMPDIR',
    'LC_ALL', 'LC_CTYPE', 'LC_NUMERIC', 'LC_TIME', 'LC_COLLATE', 'LC_MONETARY', 'LC_MESSAGES',
    'LC_PAPER', 'LC_NAME', 'LC_ADDRESS', 'LC_TELEPHONE', 'LC_MEASUREMENT', 'LC_IDENTIFICATION']) {
    const value = process.env[name];
    if (value !== undefined) env[name] = value;
  }
  // The Linux child inherits the descriptor through pre-exec chdir. Use its
  // original slot: libuv and posix_spawn have different stdio remapping order.
  if (directory.fd < 3) throw unavailable();
  return spawn('/bin/sh', ['-s'], {cwd: `/proc/self/fd/${directory.fd}`, detached: true, env, stdio: 'pipe'});
}

function terminateTree(child: ChildProcessWithoutNullStreams) {
  if (child.pid === undefined) return;
  try { process.kill(-child.pid, 'SIGKILL'); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ESRCH') child.kill('SIGKILL'); }
}

type Terminal = {
  session: string;
  handle: string;
  abort: AbortController;
  child?: ChildProcessWithoutNullStreams;
  ready: boolean;
  writing: boolean;
  output: string;
  truncated: boolean;
  exited?: string;
};

function append(terminal: Terminal, text: string) {
  if (terminal.abort.signal.aborted) return;
  if (text.length + terminal.output.length <= terminalOutputLimit) terminal.output += text;
  else {
    terminal.truncated = true;
    terminal.output = text.length >= terminalOutputLimit ? text.slice(-terminalOutputLimit)
      : terminal.output.slice(text.length - terminalOutputLimit) + text;
  }
}

export class ProjectTerminalHost {
  private readonly terminals = new Map<number, Terminal>();

  async start(
    owner: number, session: string, handle: string,
    resolveRoot: () => string | Promise<string>,
    confirm: Confirm,
  ): Promise<TerminalSnapshot> {
    if (process.platform !== 'linux') throw new Error('Project terminals are unavailable on this platform.');
    if (this.terminals.has(owner)) throw new Error('Close the other terminal in this window first.');
    const terminal: Terminal = {
      session, handle, abort: new AbortController(), ready: false, writing: false, output: '', truncated: false,
    };
    this.terminals.set(owner, terminal);
    const signal = terminal.abort.signal;
    try {
      const root = await resolveRoot();
      if (signal.aborted) return cancelled();
      if (!isAbsolute(root) || root !== resolve(root)) throw unavailable();
      const directory = await openLinuxRoot(root);
      try {
        if (signal.aborted || !await confirmStart(root, signal, confirm) || signal.aborted) return cancelled();
        await checkRoot(root, directory);
        if (signal.aborted) return cancelled();
        const child = launchShell(directory);
        terminal.child = child;
        child.stdout.setEncoding('utf8').on('data', (chunk: string) => append(terminal, chunk));
        child.stderr.setEncoding('utf8').on('data', (chunk: string) => append(terminal, chunk));
        // A broken stdin is reported by the write callback; do not treat it as an unhandled stream error.
        child.stdin.on('error', () => {});
        child.once('exit', () => { if (!signal.aborted) terminateTree(child); });
        child.once('close', (code, killedBy) => {
          terminal.exited = killedBy ? `Terminal exited (${killedBy}).`
            : code ? `Terminal exited with code ${code}.` : 'Terminal exited.';
        });
        await once(child, 'spawn').catch(() => { throw new Error('Could not start the project shell.'); });
      } finally { await directory.close(); }
      if (signal.aborted) return cancelled();
      terminal.ready = true;
      return this.drain(owner, terminal);
    } catch (error) {
      if (signal.aborted) return cancelled();
      throw error;
    } finally {
      if (!terminal.ready) this.end(owner, terminal);
    }
  }

  read(owner: number, session: string, handle: string): TerminalSnapshot {
    return this.drain(owner, this.require(owner, session, handle));
  }

  async submit(owner: number, session: string, handle: string, command: string): Promise<void> {
    const terminal = this.require(owner, session, handle);
    const input = terminal.child!.stdin;
    if (!input.writable || terminal.exited) throw notOpen();
    assertTerminalCommand(command);
    if (terminal.writing) throw new Error('The terminal is still receiving the previous command.');
    terminal.writing = true;
    append(terminal, `> ${command}\n`);
    try {
      await new Promise<void>((resolve, reject) => {
        input.write(command + '\n', error => {
          if (error) reject(new Error('Could not send the command to the terminal.'));
          else resolve();
        });
      });
    } finally { terminal.writing = false; }
  }

  stop(owner: number, session: string, handle: string) {
    const terminal = this.terminals.get(owner);
    if (terminal?.session === session && terminal.handle === handle) this.end(owner, terminal);
  }

  closeWindow(owner: number) {
    const terminal = this.terminals.get(owner);
    if (terminal) this.end(owner, terminal);
  }

  private require(owner: number, session: string, handle: string) {
    const terminal = this.terminals.get(owner);
    if (!terminal?.ready || terminal.session !== session || terminal.handle !== handle) throw notOpen();
    return terminal;
  }

  private drain(owner: number, terminal: Terminal): TerminalSnapshot {
    const {output, truncated, exited} = terminal;
    terminal.output = '';
    terminal.truncated = false;
    if (!exited) return {state: 'running', output, truncated};
    this.end(owner, terminal);
    return {state: 'exited', output, truncated, message: exited};
  }

  private end(owner: number, terminal: Terminal) {
    if (this.terminals.get(owner) !== terminal) return;
    this.terminals.delete(owner);
    terminal.abort.abort();
    const child = terminal.child;
    if (child) {
      if (!terminal.exited) terminateTree(child);
      child.stdin.destroy();
      child.stdout.destroy();
      child.stderr.destroy();
    }
  }
}
