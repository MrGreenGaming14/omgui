export interface SessionRootNative {
  sessionProjectRoot(dataDir: string, session: string, protectData?: boolean, project?: string): Promise<string>;
}
