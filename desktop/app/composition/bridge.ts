import type { IpcRenderer, IpcRendererEvent } from 'electron';
import type {Request} from '../shared/request';
import type {OmguiApi, AsyncApi, RequestBridge} from './api';
import {DETACHED_GESTURE_ACTIONS} from './detachedGestures';
import type {SessionChangesMessage} from '../shared/ipc';
import {
  bridgeRequests, RENDERER_URL_ARG, requests, SESSION_CHANGES_CHANNEL,
} from './ipc';

export function shouldExposeOmguiBridge(isMainFrame: boolean, currentURL: string, argv: readonly string[]): boolean {
  if (!isMainFrame) return false;
  const rendererURL = argv.find(arg => arg.startsWith(RENDERER_URL_ARG))?.slice(RENDERER_URL_ARG.length);
  return currentURL === rendererURL;
}

export function createFastRefreshBridge(ipc: Pick<IpcRenderer, 'invoke'>, enabled: boolean, hasUserActivation: () => boolean) {
  return {
    enabled,
    async toggle(...args: unknown[]): Promise<void> {
      if (!hasUserActivation()) throw new Error('Switching Fast Refresh requires a user gesture.');
      const request = bridgeRequests.toggleFastRefresh;
      await ipc.invoke(request.channel, ...request.parse(args));
    },
  };
}

export function createOmguiBridge(
  ipc: Pick<IpcRenderer, 'invoke' | 'sendSync'>,
  hasUserActivation: () => boolean,
  detachedGesture: (action: string) => boolean = () => false,
): RequestBridge {
  function hasGesture(action: string): boolean {
    if (hasUserActivation()) return true;
    if (!DETACHED_GESTURE_ACTIONS.has(action)) return false;
    try {
      return detachedGesture(action) === true;
    } catch {
      return false;
    }
  }

  const api = {} as AsyncApi;
  for (const name of Object.keys(requests) as (keyof AsyncApi)[]) {
    const request: Request<unknown[]> = requests[name];
    const {activation, gesture} = request;
    api[name] = async (...args: unknown[]) => {
      if (activation && !hasUserActivation()) throw new Error(activation);
      if (gesture && !hasGesture(name)) throw new Error(gesture);
      const parsed = request.parse(args);
      request.authorize?.(parsed, hasGesture);
      return ipc.invoke(request.channel, ...parsed);
    };
  }
  return {
    ...api,
    authorizeTileWindow: (...args: unknown[]) => {
      if (!hasUserActivation()) return null;
      const request = bridgeRequests.authorizeTileWindow;
      return ipc.sendSync(request.channel, ...request.parse(args));
    },
  };
}

type SessionChangesEvent = (event: IpcRendererEvent, message: SessionChangesMessage) => void;

interface SessionChangesIpc {
  invoke: IpcRenderer['invoke'];
  on(channel: string, listener: SessionChangesEvent): void;
  removeListener(channel: string, listener: SessionChangesEvent): void;
}

export function createSessionChangesBridge(
  ipc: SessionChangesIpc,
): OmguiApi['watchSessionChanges'] {
  type Subscription = {listener: Parameters<OmguiApi['watchSessionChanges']>[0]; revision?: number};
  const subscriptions = new Map<symbol, Subscription>();
  function deliver(subscription: Subscription, {revision, changes}: SessionChangesMessage) {
    const previous = subscription.revision;
    if (previous !== undefined && revision <= previous) return;
    subscription.revision = revision;
    if (changes && !changes.resync && (previous === undefined || revision > previous + 1)) {
      subscription.listener({cursor: changes.cursor, resync: true, changed: [], removed: []});
    } else {
      subscription.listener(changes);
    }
  }
  function dispatch(_event: IpcRendererEvent, message: SessionChangesMessage) {
    for (const subscription of subscriptions.values()) deliver(subscription, message);
  }

  return listener => {
    if (typeof listener !== 'function') throw new TypeError('Expected a session changes listener');
    const key = Symbol();
    if (subscriptions.size === 0) ipc.on(SESSION_CHANGES_CHANNEL, dispatch);
    subscriptions.set(key, {listener});
    void ipc.invoke(bridgeRequests.sessionChangesSnapshot.channel).then((message: SessionChangesMessage) => {
      const subscription = subscriptions.get(key);
      if (subscription) deliver(subscription, message);
    }, () => {
      const subscription = subscriptions.get(key);
      if (subscription && subscription.revision === undefined) subscription.listener(null);
    });
    return () => {
      if (subscriptions.delete(key) && subscriptions.size === 0) {
        ipc.removeListener(SESSION_CHANGES_CHANNEL, dispatch);
      }
    };
  };
}
