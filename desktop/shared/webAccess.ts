export type WebState = {url: string | null; devices: {id: string; label: string; lastSeen: number}[]};

export type WebAccessApi = {
  state(): Promise<WebState>;
  setEnabled(value: boolean): Promise<WebState>;
  revoke(id: string): Promise<WebState>;
  copy(): Promise<void>;
  subscribe(listener: () => void): () => void;
};
