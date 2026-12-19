export type SessionChatMode = 'normal' | 'plan';

export interface SessionLaunchChoices {
  model?: string;
  role?: string;
  effort?: string;
  mode?: SessionChatMode;
  permission?: string;
}
