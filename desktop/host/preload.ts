import { contextBridge, ipcRenderer } from 'electron';
import type { OmguiApi } from '../shared/api';
import { requests, type Request } from '../shared/ipc';

async function invoke<T>(request: Request<unknown[]>, args: readonly unknown[]): Promise<T> {
  return ipcRenderer.invoke(request.channel, ...request.parse(args));
}

const api: OmguiApi = {
  listSessions: (...args: unknown[]) => invoke(requests.listSessions, args),
  transcript: (...args: unknown[]) => invoke(requests.transcript, args),
  harnesses: (...args: unknown[]) => invoke(requests.harnesses, args),
  startSession: (...args: unknown[]) => invoke(requests.startSession, args),
  send: (...args: unknown[]) => invoke(requests.send, args),
  interrupt: (...args: unknown[]) => invoke(requests.interrupt, args),
  answer: (...args: unknown[]) => invoke(requests.answer, args),
};

contextBridge.exposeInMainWorld('omgui', api);
