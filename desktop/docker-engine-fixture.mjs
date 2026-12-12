import {once} from 'node:events';
import {createServer} from 'node:http';
import {join} from 'node:path';

const versionPrefix = '/v1.52';
const apiId = 'a'.repeat(64);
const workerId = 'b'.repeat(64);
const execId = 'e'.repeat(64);
const command = 'pwd';
const initialLog = Array.from({length: 48}, (_, i) =>
  `10:42:${String(i).padStart(2, '0')}  api  ${i % 3 === 0 ? 'loaded route map' : 'served GET /health 200'}\n`).join('');
const liveLog = '10:43:00  api  health probe from live stream\n';

function multiplex(channel, text) {
  const frame = Buffer.alloc(8 + Buffer.byteLength(text));
  frame[0] = channel;
  frame.writeUInt32BE(frame.length - 8, 4);
  frame.write(text, 8);
  return frame;
}

export async function startDockerEngine(root) {
  const requests = [];
  const unexpected = [];
  const logStreams = new Set();
  let activeExecs = 0;
  const connections = new Set();
  const commands = [];
  let restarted = false;
  const inspect = (id, running) => ({
    Id: id,
    Name: running ? '/api' : '/worker',
    Config: {Image: running ? 'example/web:2.4' : 'example/worker:1.8', Tty: false},
    State: {Status: running ? 'running' : 'exited', Running: running, ExitCode: 0},
    NetworkSettings: {Ports: running ? {'80/tcp': [{HostIp: '127.0.0.1', HostPort: '8080'}]} : {}},
    Mounts: [],
  });
  const container = (id, running) => ({
    Id: id,
    Names: [running ? '/api' : '/worker'],
    Image: running ? 'example/web:2.4' : 'example/worker:1.8',
    State: running ? 'running' : 'exited',
    Status: running ? (restarted ? 'Up Less than a second' : 'Up 4 minutes') : 'Exited (0) 3 minutes ago',
    Ports: running ? [{IP: '127.0.0.1', PrivatePort: 80, PublicPort: 8080, Type: 'tcp'}] : [],
  });
  const record = request => {
    const url = new URL(request.url, 'http://docker.invalid');
    const path = url.pathname.startsWith(`${versionPrefix}/`) ? url.pathname.slice(versionPrefix.length) : url.pathname;
    const entry = {method: request.method, path, query: Object.fromEntries(url.searchParams), at: performance.now()};
    requests.push(entry);
    return entry;
  };
  const server = createServer((request, response) => {
    const entry = record(request);
    const {method, path, query} = entry;
    const json = (body, code = 200) => response.writeHead(code, {'Content-Type': 'application/json'}).end(JSON.stringify(body));
    if (method === 'GET') {
      if (path === '/version') return json({ApiVersion: '1.52', MinAPIVersion: '1.44', Os: 'linux'});
      if (path === '/containers/json') return json([container(apiId, true), container(workerId, false)]);
      if (path === `/containers/${apiId}/json`) return json(inspect(apiId, true));
      if (path === `/containers/${workerId}/json`) return json(inspect(workerId, false));
      if (path === `/exec/${execId}/json`) return json({ContainerID: apiId, Running: false, ExitCode: null});
      if (path === `/containers/${apiId}/logs` && query.follow === '1') {
        logStreams.add(response);
        response.once('close', () => logStreams.delete(response));
        response.writeHead(200, {'Content-Type': 'application/vnd.docker.multiplexed-stream'});
        response.write(multiplex(1, initialLog));
        return;
      }
    }
    if (method === 'POST') {
      if (path === `/containers/${apiId}/restart`) {
        restarted = true;
        return response.writeHead(204).end();
      }
      if (path === `/containers/${apiId}/exec`) {
        const chunks = [];
        request.on('data', chunk => chunks.push(chunk));
        return request.once('end', () => {
          try {
            entry.body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
            json({Id: execId}, 201);
          } catch (error) {
            unexpected.push(`${method} ${path}: ${error.message}`);
            json({message: 'Invalid exec creation body'}, 400);
          }
        });
      }
    }
    unexpected.push(`${method} ${request.url}`);
    json({message: `Unexpected test request: ${method} ${request.url}`}, 404);
  });
  server.on('connection', socket => {
    connections.add(socket);
    socket.once('close', () => connections.delete(socket));
  });
  server.on('upgrade', (request, socket) => {
    const {method, path} = record(request);
    if (method !== 'POST' || path !== `/exec/${execId}/start` || request.headers.upgrade !== 'tcp') {
      unexpected.push(`Upgrade ${method} ${request.url}`);
      socket.end('HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n');
      return;
    }
    activeExecs++;
    socket.once('close', () => { activeExecs--; });
    socket.on('error', error => {
      if (error.code !== 'ECONNRESET' && error.code !== 'EPIPE') unexpected.push(`Exec socket: ${error.message}`);
    });
    // No shell is spawned. The terminal receives a fixed prompt and the exact
    // fixture command receives a fixed reply over the hijacked Engine stream.
    socket.write('HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\napi:/workspace$ ');
    // HTTP upgrade leaves the server socket half-open. Complete its side
    // after observing that the client disconnected.
    socket.once('end', () => socket.end());
    let line = '';
    socket.on('data', bytes => {
      line += bytes.toString('utf8');
      const end = line.search(/[\r\n]/);
      if (end === -1) return;
      const typed = line.slice(0, end);
      line = line.slice(end + 1).replace(/^\n/, '');
      commands.push(typed);
      if (typed === command) socket.write(`${typed}\r\n/workspace\r\napi:/workspace$ `);
      else socket.write('Unexpected smoke command\r\n');
    });
  });
  const listening = once(server, 'listening');
  server.listen(join(root, 'docker.sock'));
  await listening;
  return {
    apiId, command, requests, commands, unexpected,
    get activeLogs() { return logStreams.size; },
    get activeExecs() { return activeExecs; },
    releaseLog() {
      for (const stream of logStreams) stream.write(multiplex(2, liveLog));
      return logStreams.size;
    },
    close() {
      for (const socket of connections) socket.destroy();
      server.close();
    },
  };
}
