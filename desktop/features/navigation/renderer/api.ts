export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings' | 'Accounts';

export interface MobileActions {
  openPage: (page: SidebarPage) => void;
  manageTiles: () => void;
  openCommands: () => void;
  openRules: () => void;
}
