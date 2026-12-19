import {createHash, randomBytes, randomInt, randomUUID} from 'node:crypto';
import {readFile, rename, rm, writeFile} from 'node:fs/promises';
import {once} from 'node:events';
import {createServer, type IncomingMessage, type Server, type ServerResponse} from 'node:http';
import {extname, join} from 'node:path';
import type {SessionChangesMessage} from '../../../app/shared/ipc';
import type {WebServerState} from '../shared/webAccess';
import {decodeWire, encodeWire} from '../shared/webWire';

export interface WebNative {
  webStart(dataDir: string, port: number, token: string): Promise<string>;
  webStop(dataDir: string): Promise<void>;
}

interface WebHost {
  confirm(label: string, code: string, signal: AbortSignal): Promise<boolean>;
  changed(): void;
  invoke(client: object, channel: string, args: unknown[]): Promise<unknown>;
  release(client: object): void;
}

type Grant = WebServerState['devices'][number] & {digest: string; origin: string; expires: number};
type Client = {grant: Grant; streams: Set<ServerResponse>; pending?: {code: string; abort: AbortController}};
const cookie = '__Host-omgui';
const lifetime = 30 * 24 * 60 * 60;
const maxBody = 65 * 1024 * 1024;
const heartbeat = 10_000;
const maxStalls = 3;
const maxStreams = 12;
const contentTypes = new Map(Object.entries({
  '.html': 'text/html; charset=utf-8', '.css': 'text/css', '.js': 'text/javascript', '.webmanifest': 'application/manifest+json',
  '.png': 'image/png', '.ico': 'image/x-icon', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.woff': 'font/woff',
}));

function digest(token: string) {
  return createHash('sha256').update(token).digest('hex');
}

function browserLabel(agent: string) {
  const browser = /Edg/.test(agent) ? 'Edge' : /Firefox|FxiOS/.test(agent) ? 'Firefox' : /Chrome|CriOS/.test(agent) ? 'Chrome' : /Safari/.test(agent) ? 'Safari' : 'Browser';
  const device = agent.match(/iPhone|iPad|Android|Macintosh|Windows|Linux/)?.[0];
  return device ? `${browser} on ${device}` : browser;
}

function event(stream: ServerResponse, name: string, data = '{}') {
  if (!stream.write(`event: ${name}\ndata: ${data}\n\n`) && stream.writableLength > 1024 * 1024) stream.destroy();
}

export class WebServer {
  private readonly devices = new Map<string, Client>();
  private readonly store: string;
  private origin: string | null = null;
  private server?: Server;
  private saving = Promise.resolve();
  private transition = Promise.resolve();
  private pendingBytes = 0;
  private pulse?: ReturnType<typeof setInterval>;
  private streams = 0;
  private readonly stalls = new WeakMap<ServerResponse, number>();

  constructor(private readonly native: WebNative, private readonly dataDir: string, private readonly assets: string, private readonly host: WebHost) {
    this.store = join(dataDir, 'web-browsers.json');
  }

  state(): WebServerState {
    const devices = [];
    for (const {grant, pending} of this.devices.values()) {
      if (!pending && grant.expires > Date.now()) devices.push({id: grant.id, label: grant.label, lastSeen: grant.lastSeen});
    }
    return {url: this.origin, devices};
  }

  private save() {
    const grants = Array.from(this.devices.values()).filter(client => !client.pending).map(client => client.grant);
    const save = this.saving.then(async () => {
      const tmp = `${this.store}.${randomUUID()}.tmp`;
      try {
        await writeFile(tmp, JSON.stringify(grants), {flag: 'wx', mode: 0o600});
        await rename(tmp, this.store);
      } finally {
        await rm(tmp, {force: true});
      }
    });
    this.saving = save.catch(() => {});
    return save;
  }

  private close(client: Client, reason?: 'denied' | 'revoked') {
    this.devices.delete(client.grant.digest);
    client.pending?.abort.abort();
    for (const stream of client.streams) {
      if (reason) event(stream, reason);
      stream.end();
    }
    this.host.release(client);
  }

  async revoke(id: string) {
    const client = Array.from(this.devices.values()).find(client => client.grant.id === id);
    if (!client || client.pending) throw new Error('Browser is no longer paired.');
    this.close(client, 'revoked');
    this.host.changed();
    await this.save();
    return this.state();
  }

  setEnabled(enabled: boolean) {
    const change = this.transition.then(async () => {
      if (enabled && !this.server) await this.start();
      if (!enabled && this.server) await this.stop();
    });
    this.transition = change.catch(() => {});
    return change.then(() => this.state());
  }

  private async start() {
    await this.saving;
    const grants: Grant[] = await readFile(this.store, 'utf8').then(text => JSON.parse(text), error => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    const token = randomBytes(32).toString('hex');
    const server = createServer({requestTimeout: 60_000, headersTimeout: 10_000}, (req, res) => {
      if (this.server !== server || !this.origin || req.headers['x-omgui-proxy'] !== token || `https://${req.headers.host}` !== this.origin) {
        res.writeHead(403).end();
        return;
      }
      res.setHeader('Cache-Control', 'no-store');
      res.setHeader('X-Content-Type-Options', 'nosniff');
      res.setHeader('Content-Security-Policy', "frame-ancestors 'none'");
      res.setHeader('X-Frame-Options', 'DENY');
      res.setHeader('Referrer-Policy', 'no-referrer');
      res.setHeader('Cross-Origin-Resource-Policy', 'same-origin');
      void this.route(req, res).catch(() => {
        if (!res.headersSent) res.writeHead(500);
        res.end();
      });
    });
    this.server = server;
    try {
      server.listen(0, '127.0.0.1');
      await once(server, 'listening', {signal: AbortSignal.timeout(5000)});
      const address = server.address();
      if (!address || typeof address === 'string') throw new Error('Could not open the web app.');
      const origin = await this.native.webStart(this.dataDir, address.port, token);
      const url = new URL(origin);
      if (url.protocol !== 'https:' || url.origin !== origin) throw new Error('A private HTTPS address is required.');
      for (const grant of grants) {
        if (grant.origin === origin && grant.expires > Date.now()) this.devices.set(grant.digest, {grant, streams: new Set()});
      }
      this.origin = origin;
      this.host.changed();
    } catch (error) {
      await this.stop().catch(() => {});
      throw error;
    }
  }

  private async stop() {
    this.origin = null;
    clearInterval(this.pulse);
    this.pulse = undefined;
    const server = this.server;
    this.server = undefined;
    for (const client of this.devices.values()) this.close(client, client.pending ? 'denied' : undefined);
    await Promise.all([this.native.webStop(this.dataDir), this.saving]).finally(() => {
      server?.close();
      server?.closeAllConnections();
    });
    this.host.changed();
  }

  private beat() {
    for (const client of this.devices.values()) {
      if (!client.pending && client.grant.expires <= Date.now()) {
        this.close(client, 'revoked');
        continue;
      }
      for (const stream of client.streams) {
        if (!stream.writableNeedDrain) {
          this.stalls.delete(stream);
          event(stream, 'heartbeat');
          continue;
        }
        const stalls = (this.stalls.get(stream) ?? 0) + 1;
        if (stalls >= maxStalls) stream.destroy();
        else this.stalls.set(stream, stalls);
      }
    }
  }

  notify(change: 'workspace' | 'harnesses') {
    for (const client of this.devices.values()) {
      if (!client.pending) for (const stream of client.streams) event(stream, change);
    }
  }

  publish(message: SessionChangesMessage) {
    let data: string | undefined;
    for (const client of this.devices.values()) {
      if (client.pending) continue;
      if (client.grant.expires <= Date.now()) this.close(client, 'revoked');
      else for (const stream of client.streams) event(stream, 'changes', data ??= JSON.stringify(message));
    }
  }

  private async approve(client: Client) {
    const pending = client.pending!;
    const timer = setTimeout(() => pending.abort.abort(), 120_000);
    try {
      const ok = await this.host.confirm(client.grant.label, pending.code, pending.abort.signal);
      if (pending.abort.signal.aborted || !ok) return;
      client.pending = undefined;
      await this.save();
      if (this.devices.get(client.grant.digest) !== client) return;
      for (const stream of client.streams) event(stream, 'approved');
      this.host.changed();
    } catch {
      this.close(client, 'denied');
    } finally {
      clearTimeout(timer);
      if (client.pending && this.devices.get(client.grant.digest) === client) this.close(client, 'denied');
    }
  }

  private async route(req: IncomingMessage, res: ServerResponse) {
    const path = req.url!;
    const json = (data: unknown) => res.writeHead(200, {'Content-Type': 'application/json'}).end(encodeWire(data));
    if (req.method === 'POST' && (req.headers.origin !== this.origin || req.headers['content-type']?.split(';')[0] !== 'application/json')) return res.writeHead(403).end();
    if (req.method === 'GET' && path !== '/events' && path !== '/status') {
      const file = path === '/' ? '/index.html' : path;
      const mime = contentTypes.get(extname(file));
      if (!mime || !/^\/(?:[\w.-]+\/)*[\w.-]+$/.test(file) || file.includes('..')) return res.writeHead(404).end();
      if (file === '/tile-host.worker.js') res.setHeader('Content-Security-Policy', "default-src 'none'; script-src 'unsafe-eval'; frame-ancestors 'none'");
      const bytes = await readFile(join(this.assets, file)).catch(() => null);
      if (!bytes) return res.writeHead(404).end();
      return res.writeHead(200, {'Content-Type': mime}).end(bytes);
    }
    const key = req.headers.cookie?.split(/;\s*/).find(value => value.startsWith(`${cookie}=`))?.slice(cookie.length + 1);
    let client = key ? this.devices.get(digest(key)) : undefined;
    if (client && client.grant.expires <= Date.now()) {
      this.close(client, 'revoked');
      client = undefined;
    }
    if (req.method === 'GET' && path === '/status') return json({state: client ? client.pending ? 'pending' : 'approved' : 'unknown'});
    if (req.method === 'POST' && path === '/pair') {
      if (!client) {
        if (Array.from(this.devices.values()).some(item => item.pending)) return res.writeHead(429).end();
        if (this.devices.size >= 32) return res.writeHead(409).end();
        const token = randomBytes(32).toString('hex');
        const grant = {digest: digest(token), id: randomUUID(), label: browserLabel(req.headers['user-agent'] ?? ''), origin: this.origin!, lastSeen: Date.now(), expires: Date.now() + lifetime * 1000};
        client = {grant, streams: new Set(), pending: {abort: new AbortController(), code: String(randomInt(100000, 1000000))}};
        this.devices.set(grant.digest, client);
        res.setHeader('Set-Cookie', `${cookie}=${token}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=${lifetime}`);
        void this.approve(client);
      }
      return json({approved: !client.pending, code: client.pending?.code});
    }
    if (req.method === 'GET' && path === '/events') {
      if (client && client.streams.size >= maxStreams) return res.writeHead(503, {'Retry-After': '10'}).end();
      res.writeHead(200, {'Content-Type': 'text/event-stream'});
      if (!client) {
        event(res, 'revoked');
        return res.end();
      }
      client.streams.add(res);
      this.streams++;
      this.pulse ??= setInterval(() => this.beat(), heartbeat);
      const active = client;
      res.once('close', () => {
        active.streams.delete(res);
        if (!active.streams.size && this.devices.get(active.grant.digest) === active) this.host.release(active);
        if (!--this.streams) {
          clearInterval(this.pulse);
          this.pulse = undefined;
        }
      });
      event(res, client.pending ? 'pending' : 'approved');
      return;
    }
    if (req.method !== 'POST' || path !== '/rpc' || !client || client.pending) return res.writeHead(403).end();
    const length = Number(req.headers['content-length']);
    if (!Number.isSafeInteger(length) || length < 1 || length > maxBody || this.pendingBytes + length > 2 * maxBody) return res.writeHead(413).end();
    this.pendingBytes += length;
    try {
      const chunks: Buffer[] = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = decodeWire((chunks.length === 1 ? chunks[0] : Buffer.concat(chunks)).toString('utf8'));
      if (!Array.isArray(body) || typeof body[0] !== 'string' || !Array.isArray(body[1])) return res.writeHead(400).end();
      if (this.devices.get(client.grant.digest) !== client) return res.writeHead(403).end();
      client.grant.lastSeen = Date.now();
      const value = await this.host.invoke(client, body[0], body[1]);
      if (this.devices.get(client.grant.digest) !== client) return res.writeHead(403).end();
      return json({value});
    } catch (error) {
      return json({error: error instanceof Error ? error.message : 'Web request failed.'});
    } finally {
      this.pendingBytes -= length;
    }
  }
}
