import {randomUUID} from 'node:crypto';
import {lstat, mkdir, rename, rm, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import type {WebServerState, WebState, WebStatus} from '../shared/webAccess';

export interface WebRuntime {
  state(): WebServerState;
  setEnabled(enabled: boolean): Promise<WebServerState>;
}

export const WEB_APP_FLAG = 'web-app-enabled';
const retryDelays = [2_000, 5_000, 10_000, 20_000, 30_000];

function message(error: unknown) {
  return error instanceof Error && error.message ? error.message : String(error);
}

export class WebServing {
  private readonly flag: string;
  private readonly loaded: Promise<void>;
  private queue: Promise<unknown>;
  private desired = false;
  private error: string | null = null;
  private choice = 0;
  private starts = 0;
  private pauses = 0;
  private failures = 0;
  private closed = false;
  private timer?: NodeJS.Timeout;

  constructor(
    private readonly runtime: WebRuntime, private readonly dataDir: string, private readonly changed: () => void,
    private readonly delays = retryDelays,
  ) {
    this.flag = join(dataDir, WEB_APP_FLAG);
    this.loaded = this.load();
    this.queue = this.loaded;
  }

  private async load() {
    try {
      const info = await lstat(this.flag).catch(error => {
        if (error?.code === 'ENOENT') return null;
        throw error;
      });
      if (info && !info.isFile()) throw new Error(`${this.flag} isn't a file`);
      if (this.choice === 0) this.desired = info !== null;
    } catch (error) {
      if (this.choice === 0) this.error = `Couldn't read the saved Web app setting, so it stays off: ${message(error)}`;
    }
  }

  private enqueue<T>(work: () => Promise<T>): Promise<T> {
    const next = this.queue.then(work);
    this.queue = next.catch(() => {});
    return next;
  }

  private snapshot(): WebState {
    const raw = this.runtime.state();
    return {...raw, desired: this.desired, status: this.status(raw.url !== null), error: this.error};
  }

  private status(serving: boolean): WebStatus {
    if (!this.desired) return serving ? 'stopping' : 'off';
    if (this.pauses) return 'paused';
    if (serving) return 'on';
    return this.starts ? 'starting' : 'waiting';
  }

  async state(): Promise<WebState> {
    await this.loaded;
    return this.snapshot();
  }

  restore(): void {
    void this.retry();
  }

  setEnabled(enabled: boolean): Promise<WebState> {
    if (this.closed) return Promise.reject(new Error('Oh My GUI is shutting down.'));
    const choice = ++this.choice;
    this.desired = enabled;
    this.failures = 0;
    this.cancelRetry();
    if (enabled) this.starts++;
    this.changed();
    return this.enqueue(async () => {
      try {
        if (choice !== this.choice) return;
        if (enabled) await this.turnOn(choice);
        else await this.turnOff();
      } finally {
        if (enabled) this.starts--;
        this.changed();
      }
    }).then(() => this.snapshot());
  }

  private async turnOn(choice: number) {
    const tmp = `${this.flag}.${randomUUID()}.tmp`;
    try {
      await mkdir(this.dataDir, {recursive: true, mode: 0o700});
      await writeFile(tmp, '', {flag: 'wx', mode: 0o600});
      await rename(tmp, this.flag);
    } catch (error) {
      await rm(tmp, {force: true}).catch(() => {});
      await rm(this.flag, {force: true}).catch(() => {});
      if (choice === this.choice) {
        this.desired = false;
        this.error = `Couldn't save the Web app setting, so it stays off: ${message(error)}`;
      }
      return;
    }
    if (choice !== this.choice) return;
    this.error = null;
    await this.attempt();
  }

  private async turnOff() {
    let failure: string | null = null;
    await this.runtime.setEnabled(false).catch(error => { failure = `Couldn't stop the web app cleanly: ${message(error)}`; });
    await rm(this.flag, {force: true}).catch(error => {
      failure = `The web app is off, but the setting couldn't be saved, so it may turn on again the next time Oh My GUI starts: ${message(error)}`;
    });
    this.error = failure;
  }

  private async attempt() {
    if (this.closed || !this.desired || this.pauses) return;
    try {
      await this.runtime.setEnabled(true);
      this.failures = 0;
      this.error = null;
    } catch (error) {
      this.error = message(error);
      if (this.desired && !this.closed && !this.pauses) this.retryLater();
    }
  }

  private retry() {
    this.starts++;
    this.changed();
    return this.enqueue(async () => {
      try {
        await this.attempt();
      } finally {
        this.starts--;
        this.changed();
      }
    });
  }

  private retryLater() {
    const delay = this.delays[Math.min(this.failures, this.delays.length - 1)];
    this.failures++;
    this.cancelRetry();
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.retry();
    }, delay);
    this.timer.unref?.();
  }

  private cancelRetry() {
    clearTimeout(this.timer);
    this.timer = undefined;
  }

  async pauseFor<T>(work: () => Promise<T>): Promise<T> {
    this.pauses++;
    if (this.desired) this.error = null;
    this.cancelRetry();
    this.changed();
    try {
      await this.enqueue(() => this.runtime.setEnabled(false));
      return await work();
    } finally {
      if (--this.pauses === 0 && this.desired && !this.closed) {
        this.failures = 0;
        void this.retry();
      }
      this.changed();
    }
  }

  shutdown(): Promise<void> {
    this.closed = true;
    this.cancelRetry();
    return this.enqueue(() => this.runtime.setEnabled(false)).then(() => {});
  }
}
