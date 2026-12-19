export interface FullOutputApi {
  copyFullOutput(id: string, callId: string): Promise<{status: 'copied' | 'unavailable'}>;
}
