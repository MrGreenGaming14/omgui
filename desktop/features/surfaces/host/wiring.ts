import type {BrowserWindow, Dialog, WebFrameMain} from 'electron';
import {SURFACE_DOCUMENT_EXTENSIONS, SURFACE_HTML_EXTENSIONS} from '../shared/api';

export {registerSurfaces, type SurfacesNative} from './surfaces';

export const SURFACES_NATIVE_EXPORTS = [
  "surfacesSnapshot", "surfacesOpenUrl", "surfacesOpenFile", "surfacesConnect", "surfacesOpenAvailable", "surfacesClose",
  "surfacesSetCapture", "surfacesFrame", "surfacesRelease", "surfacesInput", "surfacesDocument", "surfacesPage",
  "surfacesLinkUrl", "surfacesOpenSessionFile", "surfacesPreview",
] as const;

export async function chooseSurfaceFile(window: BrowserWindow, dialog: Dialog, closing: () => boolean,
  checkFrame: (frame: WebFrameMain) => void): Promise<string | null> {
  const frame = window.webContents.mainFrame;
  const { canceled, filePaths: [path] } = await dialog.showOpenDialog(window, {
    title: "Open a file as a surface",
    properties: ["openFile"],
    filters: [
      { name: "Documents and pages", extensions: [...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS] },
    ],
  });
  if (canceled || !path || closing() || window.isDestroyed()) return null;
  checkFrame(frame);
  return path;
}
