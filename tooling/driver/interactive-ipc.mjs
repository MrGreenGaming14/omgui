import {readFile} from 'node:fs/promises';
import {createConnection, createServer} from 'node:net';

export const commandTimeout = 30_000;
const marker = '.omgui-interactive';
export const markerPath = root => `${root}/${marker}`;

export async function processStart(pid) {
  try {
    const stat = await readFile(`/proc/${pid}/stat`, 'utf8');
    const fields = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
    return fields[0] === 'Z' || fields[0] === 'X' ? null : fields[19];
  } catch (error) {
    if (error.code !== 'ENOENT' && error.code !== 'ESRCH') throw error;
    return null;
  }
}

export function bind(path, onConnection = socket => socket.destroy()) {
  const server = createServer({allowHalfOpen: true}, onConnection);
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(path, () => resolve(server));
  });
}

function exchange(socket, limit, timeout, send) {
  return new Promise((resolve, reject) => {
    let bytes = 0;
    const chunks = [];
    const timer = setTimeout(() => finish(Object.assign(new Error('Interactive driver timed out.'), {code: 'ETIMEDOUT'})), timeout);
    const finish = (error, value) => {
      clearTimeout(timer);
      socket.off('data', receive).off('end', ended).off('close', ended).off('error', fail);
      if (error) reject(error);
      else resolve(value);
    };
    const fail = error => finish(error);
    const ended = () => finish(new Error('Interactive driver closed the connection without a reply.'));
    const receive = chunk => {
      const end = chunk.indexOf(10);
      const part = end < 0 ? chunk : chunk.subarray(0, end);
      bytes += part.length;
      if (bytes > limit) return finish(new Error('Interactive driver message is too large.'));
      chunks.push(part);
      if (end < 0) return;
      let value;
      try {
        value = JSON.parse(Buffer.concat(chunks, bytes).toString('utf8'));
      } catch (error) {
        return finish(error);
      }
      finish(null, value);
    };
    socket.on('data', receive).once('end', ended).once('close', ended).once('error', fail);
    if (send) socket.end(`${JSON.stringify(send)}\n`);
  });
}

export async function request(path, token, args, timeout = commandTimeout + 1_000) {
  const socket = createConnection(path);
  try {
    const reply = await exchange(socket, 8 * 1024 * 1024, timeout, {token, args});
    if (reply?.ok === true) return reply.value;
    throw new Error(reply?.error ?? 'Invalid response from interactive driver.');
  } finally {
    socket.destroy();
  }
}

export function serve(path, token, dispatch) {
  return bind(path, socket => {
    socket.on('error', () => socket.destroy());
    void (async () => {
      const reply = await exchange(socket, 128 * 1024, 2_000).then(async message => {
        if (message.token !== token || !Array.isArray(message.args) ||
            !message.args.every(arg => typeof arg === 'string')) {
          return {ok: false, error: 'Invalid interactive driver request.'};
        }
        return {ok: true, value: await dispatch(message.args)};
      }).catch(error => ({ok: false, error: error.message}));
      socket.end(`${JSON.stringify(reply)}\n`);
    })();
  });
}
