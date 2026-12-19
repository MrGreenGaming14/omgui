import {requestsFor} from '../../../app/shared/request';
import {
  type ToolsApi, type PluginHarness, PLUGIN_HARNESSES, type ToolId, type ServerForm, type HostForm,
  type HostLimits, type PluginAction, PLUGIN_ACTIONS, type PluginActionKind, type SandboxSettings,
  type ServerAction, type HostPromptAnswer,
} from './api';
import {record, plainText, int, flag as bool} from '../../../app/shared/validation';
import {LONE_SURROGATE, MAX_HOST_PATHS, hostPathError, hostPromptAnswer} from './tools';

const tools = 'Changing tools requires a user gesture.';
const request = requestsFor<ToolsApi>({
  gesture: {
    toolsAddServer: tools,
    toolsImportSubmit: tools,
    toolsServerAction: tools,
    toolsSaveLimits: tools,
    sandboxSave: tools,
    sandboxRunApply: tools,
    toolsPluginRun: tools,
    toolsOpenAgyMarketplace: tools,
    toolsAnswerHostPrompt: tools,
  },
});

function formRecord(input: unknown, keys: readonly string[], label: string): Record<string, unknown> {
  const value = record(input, label);
  const actual = Object.keys(value);
  if (actual.length !== keys.length || !keys.every(key => Object.hasOwn(value, key))) throw new TypeError(`Invalid ${label}`);
  return value;
}

function string(value: unknown, label: string, max: number, empty = false): string {
  if (!empty && value === '') throw new TypeError(`Invalid ${label}`);
  return plainText(value, max, label);
}

function parseToolsProject(value: unknown): string {
  if (typeof value !== 'string' || value.length > 1024 || value.includes('\0') || LONE_SURROGATE.test(value)) throw new TypeError('Invalid project');
  return value;
}

function harness(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(value)) throw new TypeError('Invalid harness');
  return value;
}

function parsePluginHarness(value: unknown): PluginHarness {
  if (!PLUGIN_HARNESSES.includes(value as PluginHarness)) throw new TypeError('Invalid plugin harness');
  return value as PluginHarness;
}

function serverName(value: unknown): string {
  if (typeof value !== 'string' || !/^[A-Za-z0-9._-]{1,255}$/.test(value)) throw new TypeError('Invalid server name');
  return value;
}

function alias(value: unknown): string {
  const text = string(value, 'host alias', 255);
  if (/\s/u.test(text) || text.startsWith('-')) throw new TypeError('Invalid host alias');
  return text;
}

function index(value: unknown, label: string): number {
  return int(value, 0, 0xffff_ffff, label);
}

function parseToolIds(value: unknown): ToolId[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > 1024) throw new TypeError('Choose between 1 and 1024 tools');
  return value.map(item => {
    const entry = formRecord(item, ['server', 'tool'], 'tool');
    return {server: string(entry.server, 'server name', 255, true), tool: string(entry.tool, 'tool name', 255)};
  });
}

function parseServerForm(value: unknown): ServerForm {
  const form = formRecord(value, ['name', 'http', 'command', 'url'], 'server form');
  return {
    name: string(form.name, 'server name', 255, true),
    http: bool(form.http, 'server kind'),
    command: string(form.command, 'server command', 16 * 1024, true),
    url: string(form.url, 'server URL', 4096, true),
  };
}

function parseHostForm(value: unknown): HostForm {
  const form = formRecord(value, ['alias', 'hostname', 'user', 'port'], 'host form');
  return {
    alias: string(form.alias, 'host alias', 255, true),
    hostname: string(form.hostname, 'hostname', 255, true),
    user: string(form.user, 'user', 255, true),
    port: string(form.port, 'port', 16, true),
  };
}

function parseHostLimits(value: unknown): HostLimits {
  const limits = formRecord(value, ['readOnly', 'commands', 'autoApprove', 'allowedPaths'], 'host limits');
  const {allowedPaths} = limits;
  if (!Array.isArray(allowedPaths) || allowedPaths.length > MAX_HOST_PATHS) throw new TypeError('Invalid allowed paths');
  const paths: string[] = [];
  for (const path of allowedPaths) {
    if (typeof path !== 'string') throw new TypeError('Invalid allowed path');
    const error = hostPathError(paths, path);
    if (error) throw new TypeError(error);
    paths.push(path);
  }
  return {
    readOnly: bool(limits.readOnly, 'read only'),
    commands: bool(limits.commands, 'commands'),
    autoApprove: bool(limits.autoApprove, 'auto approve'),
    allowedPaths: paths,
  };
}

function parsePluginAction(value: unknown): PluginAction {
  const action = record(value, 'plugin action');
  const harness = parsePluginHarness(action.harness);
  const updatePin = harness === 'opencode' && action.kind === 'update';
  formRecord(action, updatePin ? ['harness', 'kind', 'target', 'scope', 'previous'] : ['harness', 'kind', 'target', 'scope'], 'plugin action');
  if (!PLUGIN_ACTIONS.includes(action.kind as PluginActionKind)) throw new TypeError('Invalid plugin action');
  return {
    harness,
    kind: action.kind as PluginActionKind,
    target: string(action.target, 'plugin target', 1024),
    scope: action.scope === null ? null : string(action.scope, 'plugin scope', 64),
    ...(updatePin ? {previous: string(action.previous, 'previous OpenCode plugin', 1024)} : {}),
  };
}

function parseSandboxSettings(value: unknown): SandboxSettings {
  const settings = formRecord(value, ['dockerImage', 'dockerNetwork', 'firecrackerKernel', 'firecrackerRootfs', 'vmDisk', 'vmKernel', 'sshHosts'], 'sandbox settings');
  const {sshHosts} = settings;
  if (!Array.isArray(sshHosts) || sshHosts.length > 64) throw new TypeError('Too many SSH hosts');
  function guestPath(value: unknown, label: string): string {
    const path = string(value, label, 4096, true);
    if (/\p{Cf}/u.test(path)) throw new TypeError(`Invalid ${label}`);
    return path;
  }
  return {
    dockerImage: string(settings.dockerImage, 'image', 255, true),
    dockerNetwork: bool(settings.dockerNetwork, 'network'),
    firecrackerKernel: guestPath(settings.firecrackerKernel, 'Firecracker kernel path'),
    firecrackerRootfs: guestPath(settings.firecrackerRootfs, 'Firecracker root filesystem path'),
    vmDisk: guestPath(settings.vmDisk, 'QEMU disk path'),
    vmKernel: guestPath(settings.vmKernel, 'QEMU kernel path'),
    sshHosts: sshHosts.map(alias),
  };
}

function serverAction(value: unknown): ServerAction {
  if (value !== 'start' && value !== 'stop' && value !== 'restart' && value !== 'remove') throw new TypeError('Invalid server action');
  return value;
}

function indices(value: unknown): number[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > 1024) throw new TypeError('Invalid import selection');
  return value.map(item => index(item, 'import selection'));
}

export const toolsRequests = {
  toolsSnapshot: request('toolsSnapshot', 2, ([project, id]): [string, string | null] => [parseToolsProject(project), harness(id)]),
  toolsSetEnabled: request('toolsSetEnabled', 3, ([project, tools, enabled]): [string, ToolId[], boolean] =>
    [parseToolsProject(project), parseToolIds(tools), bool(enabled, 'enabled')]),
  toolsServerAction: request('toolsServerAction', 2, ([name, action]): [string, ServerAction] => [serverName(name), serverAction(action)]),
  toolsAddServer: request('toolsAddServer', 1, ([form]): [ServerForm] => [parseServerForm(form)]),
  toolsImportScan: request('toolsImportScan', 1, ([project]): [string] => [parseToolsProject(project)]),
  toolsImportSubmit: request('toolsImportSubmit', 2, ([scan, picked]): [number, number[]] => [index(scan, 'scan'), indices(picked)]),
  toolsAddHost: request('toolsAddHost', 1, ([form]): [HostForm] => [parseHostForm(form)]),
  toolsImportSshHosts: request('toolsImportSshHosts', 0, (): [] => []),
  toolsRemoveHost: request('toolsRemoveHost', 1, ([name]): [string] => [alias(name)]),
  toolsSaveLimits: request('toolsSaveLimits', 2, ([name, limits]): [string, HostLimits] => [alias(name), parseHostLimits(limits)]),
  toolsAudit: request('toolsAudit', 1, ([name]): [string] => [alias(name)]),
  toolsHostPrompts: request('toolsHostPrompts', 0, (): [] => []),
  toolsAnswerHostPrompt: request('toolsAnswerHostPrompt', 2, ([id, value]): [number, HostPromptAnswer] =>
    [int(id, 1, Number.MAX_SAFE_INTEGER, 'host question'), hostPromptAnswer(value)]),
  toolsPlugins: request('toolsPlugins', 3, ([id, project, available]): [PluginHarness, string, boolean] =>
    [parsePluginHarness(id), parseToolsProject(project), bool(available, 'catalog choice')]),
  toolsPluginDetails: request('toolsPluginDetails', 4, ([id, project, plugin, scope]): [PluginHarness, string, string, string | null] =>
    [parsePluginHarness(id), parseToolsProject(project), string(plugin, 'plugin', 1024), scope === null ? null : string(scope, 'plugin scope', 64)]),
  toolsPluginPreview: request('toolsPluginPreview', 2, ([project, action]): [string, PluginAction] => [parseToolsProject(project), parsePluginAction(action)]),
  toolsPluginCancel: request('toolsPluginCancel', 1, ([id]): [number] => [index(id, 'plugin action')]),
  toolsPluginRun: request('toolsPluginRun', 1, ([id]): [number] => [index(id, 'plugin action')]),
  toolsOpenAgyMarketplace: request('toolsOpenAgyMarketplace', 0, (): [] => []),
  sandboxSnapshot: request('sandboxSnapshot', 1, ([recheck]): [boolean] => [bool(recheck, 'recheck')]),
  sandboxSave: request('sandboxSave', 2, ([settings, revision]): [SandboxSettings, string] => {
    if (typeof revision !== 'string' || revision.length !== 64 || /[^0-9a-f]/.test(revision)) throw new TypeError('Invalid sandbox revision');
    return [parseSandboxSettings(settings), revision];
  }),
  sandboxRunDetail: request('sandboxRunDetail', 1, ([run]): [number] => [index(run, 'sandbox run')]),
  sandboxRunApply: request('sandboxRunApply', 1, ([run]): [number] => [index(run, 'sandbox run')]),
};
