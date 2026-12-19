export type WebServerState = {url: string | null; devices: {id: string; label: string; lastSeen: number}[]};

export type WebStatus = 'off' | 'starting' | 'on' | 'waiting' | 'paused' | 'stopping';

export type WebState = WebServerState & {desired: boolean; status: WebStatus; error: string | null};

export type WebAccessApi = {
  state(): Promise<WebState>;
  setEnabled(value: boolean): Promise<WebState>;
  revoke(id: string): Promise<WebState>;
  copy(): Promise<void>;
  subscribe(listener: () => void): () => void;
};

export interface WebApi {
  readonly webAccess?: WebAccessApi;
}
