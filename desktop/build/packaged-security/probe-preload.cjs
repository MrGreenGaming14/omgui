const { ipcRenderer } = require('electron');

const frame = process.isMainFrame ? 'main' : 'sub';
ipcRenderer.invoke('omgui:listSessions').then(
  value => ipcRenderer.send('packaged-security:probe', { frame, ok: true, valueType: typeof value }),
  error => ipcRenderer.send('packaged-security:probe', {
    frame,
    ok: false,
    message: error && typeof error.message === 'string' ? error.message : String(error),
  }),
);
