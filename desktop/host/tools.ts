import {dialog, type BrowserWindow} from 'electron';
import {
  toolsRequests as requests, type AuditRow, type FormResult, type ImportResult, type ImportScan, type PluginDetails,
  type PluginListing, type PluginOutcome, type PluginPreview, type SandboxSnapshot, type ToolsSnapshot,
} from '../shared/tools';
import type {DesktopHandle} from './feature-host';

export const AGY_MARKETPLACE = 'https://antigravity.google/docs/marketplace/#browse-marketplace-plugins';

export interface ToolsNative {
  toolsSnapshot(dataDir: string, project: string, harness?: string): Promise<string>;
  toolsSetEnabled(dataDir: string, project: string, tools: string, enabled: boolean): Promise<void>;
  toolsServerAction(dataDir: string, name: string, action: string): Promise<void>;
  toolsAddServer(dataDir: string, form: string, apply: boolean): Promise<string>;
  toolsImportScan(dataDir: string, project: string): Promise<string>;
  toolsImportSubmit(dataDir: string, scan: number, indices: number[]): Promise<string>;
  toolsAddHost(dataDir: string, form: string): Promise<string>;
  toolsImportSshHosts(dataDir: string): Promise<string>;
  toolsRemoveHost(dataDir: string, alias: string): Promise<void>;
  toolsSaveLimits(dataDir: string, alias: string, limits: string): Promise<string | null | undefined>;
  toolsAudit(dataDir: string, alias: string): Promise<string>;
  toolsPlugins(dataDir: string, harness: string, project: string, available: boolean): Promise<string>;
  toolsPluginDetails(dataDir: string, harness: string, project: string, plugin: string, scope?: string): Promise<string>;
  toolsPluginPreview(dataDir: string, project: string, action: string): Promise<string>;
  toolsPluginCancel(dataDir: string): Promise<void>;
  toolsPluginRun(dataDir: string, id: number): Promise<string>;
  sandboxSnapshot(dataDir: string, recheck: boolean): Promise<string>;
  sandboxSave(dataDir: string, settings: string): Promise<string>;
}

export const TOOLS_NATIVE_EXPORTS = [
  'toolsSnapshot', 'toolsSetEnabled', 'toolsServerAction', 'toolsAddServer', 'toolsImportScan', 'toolsImportSubmit',
  'toolsAddHost', 'toolsImportSshHosts', 'toolsRemoveHost', 'toolsSaveLimits', 'toolsAudit', 'toolsPlugins',
  'toolsPluginDetails', 'toolsPluginPreview', 'toolsPluginCancel', 'toolsPluginRun', 'sandboxSnapshot', 'sandboxSave',
] as const satisfies readonly (keyof ToolsNative)[];

/** The parts of a confirmation the host shows before a command it did not plan itself runs. */
export interface Confirmation {title: string; message: string; detail: string; button: string}

/** Make renderer-supplied text safe to show in a native dialog: no bidi or line controls can disguise it. */
export function dialogText(text: string): string {
  return text.replace(/[\p{Cf}\p{Zl}\p{Zp}\p{Cc}]/gu, ' ');
}

export function serverConfirmation(name: string, command: string): Confirmation {
  return {
    title: 'Add MCP server?',
    message: `Add “${dialogText(name)}” and start it now?`,
    detail: `Oh My GUI runs this command on your computer whenever the server starts:\n\n${dialogText(command)}`,
    button: 'Add and start',
  };
}

export function pluginConfirmation(preview: Pick<PluginPreview, 'title' | 'label' | 'command' | 'cwd'>): Confirmation {
  return {
    title: `${preview.title}?`,
    message: `${dialogText(preview.title)} with ${dialogText(preview.label)}?`,
    detail: `Oh My GUI runs this command in ${dialogText(preview.cwd)}:\n\n${dialogText(preview.command)}`,
    button: 'Run',
  };
}

function json<T>(source: string): T {
  return JSON.parse(source) as T;
}

export function registerTools(handle: DesktopHandle, native: ToolsNative, dataDir: string, openExternal: (url: string) => Promise<void>): void {
  const prompting = new WeakSet<BrowserWindow>();
  const previews = new WeakMap<BrowserWindow, PluginPreview>();

  async function confirm(window: BrowserWindow, confirmation: Confirmation): Promise<boolean> {
    if (prompting.has(window)) throw new Error('A tools dialog is already open');
    const frame = window.webContents.mainFrame;
    prompting.add(window);
    try {
      const answer = await dialog.showMessageBox(window, {
        type: 'warning', title: confirmation.title, message: confirmation.message, detail: confirmation.detail,
        buttons: ['Cancel', confirmation.button], defaultId: 0, cancelId: 0, noLink: true,
      });
      return answer.response === 1 && !window.isDestroyed() && !window.webContents.isDestroyed() && window.webContents.mainFrame === frame;
    } finally {
      prompting.delete(window);
    }
  }

  handle(requests.toolsSnapshot, async (_window, project, harness) =>
    json<ToolsSnapshot>(await native.toolsSnapshot(dataDir, project, harness ?? undefined)));
  handle(requests.toolsSetEnabled, (_window, project, tools, enabled) =>
    native.toolsSetEnabled(dataDir, project, JSON.stringify(tools), enabled));
  handle(requests.toolsServerAction, (_window, name, action) => native.toolsServerAction(dataDir, name, action));
  handle(requests.toolsAddServer, async (window, form) => {
    const body = JSON.stringify(form);
    // Validate first so a field error never asks to run anything.
    const checked = json<FormResult>(await native.toolsAddServer(dataDir, body, false));
    if (checked.errors) return checked;
    if (!form.http && !await confirm(window, serverConfirmation(form.name.trim(), form.command.trim()))) return null;
    return json<FormResult>(await native.toolsAddServer(dataDir, body, true));
  });
  handle(requests.toolsImportScan, async (_window, project) => json<ImportScan>(await native.toolsImportScan(dataDir, project)));
  handle(requests.toolsImportSubmit, async (_window, scan, indices) =>
    json<ImportResult[]>(await native.toolsImportSubmit(dataDir, scan, indices)));
  handle(requests.toolsAddHost, async (_window, form) => json<FormResult>(await native.toolsAddHost(dataDir, JSON.stringify(form))));
  handle(requests.toolsImportSshHosts, async () => json<string | null>(await native.toolsImportSshHosts(dataDir)));
  handle(requests.toolsRemoveHost, (_window, alias) => native.toolsRemoveHost(dataDir, alias));
  handle(requests.toolsSaveLimits, async (_window, alias, limits) =>
    (await native.toolsSaveLimits(dataDir, alias, JSON.stringify(limits))) ?? null);
  handle(requests.toolsAudit, async (_window, alias) => json<AuditRow[]>(await native.toolsAudit(dataDir, alias)));
  handle(requests.toolsPlugins, async (_window, harness, project, available) =>
    json<PluginListing>(await native.toolsPlugins(dataDir, harness, project, available)));
  handle(requests.toolsPluginDetails, async (_window, harness, project, plugin, scope) =>
    json<PluginDetails>(await native.toolsPluginDetails(dataDir, harness, project, plugin, scope ?? undefined)));
  handle(requests.toolsPluginPreview, async (window, project, action) => {
    previews.delete(window);
    const preview = json<PluginPreview>(await native.toolsPluginPreview(dataDir, project, JSON.stringify(action)));
    previews.set(window, preview);
    return preview;
  });
  handle(requests.toolsPluginCancel, async window => {
    previews.delete(window);
    await native.toolsPluginCancel(dataDir);
  });
  handle(requests.toolsPluginRun, async (window, id) => {
    const preview = previews.get(window);
    if (!preview || preview.id !== id) throw new Error('Plan the plugin action again');
    if (!await confirm(window, pluginConfirmation(preview))) return null;
    previews.delete(window);
    return json<PluginOutcome>(await native.toolsPluginRun(dataDir, id));
  });
  handle(requests.toolsOpenAgyMarketplace, () => openExternal(AGY_MARKETPLACE));
  handle(requests.sandboxSnapshot, async (_window, recheck) => json<SandboxSnapshot>(await native.sandboxSnapshot(dataDir, recheck)));
  handle(requests.sandboxSave, async (_window, settings) => json<SandboxSnapshot>(await native.sandboxSave(dataDir, JSON.stringify(settings))));
}
