import type {BrowserWindow, Dialog, MessageBoxOptions} from 'electron';

type TileUI = Record<
  'appData' | 'click' | 'clickButton' | 'clickTab' | 'evaluate' | 'expectPage' | 'focusWindow' | 'press' |
  'screenshot' | 'selectSession' | 'type' | 'typeMessage' | 'waitFor',
  (...args: never[]) => unknown
>;

export function interceptSessionConsent(dialog: Dialog): {
  prompts: {parent: BrowserWindow; options: MessageBoxOptions; respond(response: number): void}[];
  arm(): number;
};

export function exerciseUserTiles(
  window: BrowserWindow, Window: typeof BrowserWindow, consent: ReturnType<typeof interceptSessionConsent>, ui: TileUI,
): Promise<{
  first: string;
  second: string;
  transcript: string;
  transcriptPane: string;
  scriptPath: string;
  checklist: {instance: string; pane: string};
}>;
