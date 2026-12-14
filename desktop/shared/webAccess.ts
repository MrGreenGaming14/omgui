/** What the raw web server is serving right now. */
export type WebServerState = {url: string | null; devices: {id: string; label: string; lastSeen: number}[]};

/**
 * - `off`: not wanted.
 * - `starting`: wanted; an attempt to serve is running.
 * - `on`: wanted and serving.
 * - `waiting`: wanted, the last attempt failed and another follows automatically.
 * - `paused`: wanted, stopped while Tailscale settings change; resumes afterwards.
 * - `stopping`: no longer wanted; still serving until the stop completes.
 */
export type WebStatus = 'off' | 'starting' | 'on' | 'waiting' | 'paused' | 'stopping';

/** The desktop's saved choice (`desired`) next to what the server is doing. */
export type WebState = WebServerState & {desired: boolean; status: WebStatus; error: string | null};

export type WebAccessApi = {
  state(): Promise<WebState>;
  setEnabled(value: boolean): Promise<WebState>;
  revoke(id: string): Promise<WebState>;
  copy(): Promise<void>;
  subscribe(listener: () => void): () => void;
};
