import {dialog, type BrowserWindow} from 'electron';
import {parseSessionExportExtension, parseSessionImportResult} from '../shared/sessions';
import {sessionsRequests} from '../shared/wiring';
import type {DesktopHandle} from '../../../app/host/api';

export interface SessionsNative {
  sessionExportExtension(dataDir: string, id: string, xml: boolean): Promise<string>;
  exportSession(dataDir: string, id: string, outPath: string, xml: boolean): Promise<void>;
  importSession(dataDir: string, nativePath: string): Promise<string>;
}

export function registerSessions(
  handle: DesktopHandle,
  native: SessionsNative,
  dataDir: string,
  isShuttingDown: () => boolean,
): void {
  let dialogOpen = false;

  function windowReady(window: BrowserWindow, frame: unknown): boolean {
    return !isShuttingDown() && !window.isDestroyed() && !window.webContents.isDestroyed() &&
      window.webContents.mainFrame === frame;
  }

  handle(sessionsRequests.importSession, async (window) => {
    if (dialogOpen) throw new Error('A session file dialog is already open');
    dialogOpen = true;
    try {
      const frame = window.webContents.mainFrame;
      const {canceled, filePaths: [filePath]} = await dialog.showOpenDialog(window, {
        title: 'Import native session',
        properties: ['openFile'],
        filters: [
          {name: 'Session files', extensions: ['jsonl', 'json']},
          {name: 'All files', extensions: ['*']},
        ],
      });
      if (canceled || !filePath || !windowReady(window, frame)) return null;
      const id = await native.importSession(dataDir, filePath);
      return parseSessionImportResult({id});
    } finally {
      dialogOpen = false;
    }
  });

  handle(sessionsRequests.exportSession, async (window, id, format) => {
    if (dialogOpen) throw new Error('A session file dialog is already open');
    dialogOpen = true;
    try {
      const frame = window.webContents.mainFrame;
      const xml = format === 'xml';
      const extension = parseSessionExportExtension(await native.sessionExportExtension(dataDir, id, xml));
      if (!windowReady(window, frame)) return null;
      const {canceled, filePath} = await dialog.showSaveDialog(window, {
        title: xml ? 'Export session as XML' : 'Export session as native file',
        defaultPath: `${id}.${extension}`,
        filters: xml
          ? [{name: 'XML files', extensions: ['xml']}, {name: 'All files', extensions: ['*']}]
          : extension === 'json'
            ? [{name: 'OpenCode JSON files', extensions: ['json']}, {name: 'All files', extensions: ['*']}]
            : [{name: 'JSONL session files', extensions: ['jsonl']}, {name: 'All files', extensions: ['*']}],
      });
      if (canceled || !filePath || !windowReady(window, frame)) return null;
      await native.exportSession(dataDir, id, filePath, xml);
      return {path: filePath};
    } finally {
      dialogOpen = false;
    }
  });
}
