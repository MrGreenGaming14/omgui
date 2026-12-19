import {extensionRegistry} from '../../extensions/shared/api';
import {surfaceTiles} from '../../surfaces/shared/api';
import type {IconName} from '@astryxdesign/core/Icon';
import {isCoreTile, type BuiltinTile, type CoreTile} from '../shared/api';

export type TileIcon = IconName | 'chat' | 'notes' | 'folder' | 'script';

type TileLifecycle = 'own' | 'slots' | 'retain' | 'pause';

const coreCatalog = {
  sidebar: {title: 'Sidebar', icon: 'viewColumns', lifecycle: 'retain'},
  chat: {title: 'Chat', icon: 'chat', lifecycle: 'slots'},
  composer: {title: 'Composer', icon: 'arrowUp', lifecycle: 'slots'},
  decisions: {title: 'Decisions', icon: 'checkDouble', lifecycle: 'slots'},
  notes: {title: 'Notes', icon: 'notes', lifecycle: 'retain'},
  files: {title: 'Files', icon: 'folder', lifecycle: 'pause'},
  terminal: {title: 'Terminal', icon: 'script', lifecycle: 'own'},
  'process-manager': {title: 'Process Manager', icon: 'arrowsUpDown', lifecycle: 'own'},
  ...surfaceTiles,
  diff: {title: 'Diff', icon: 'viewColumns', lifecycle: 'pause'},
  agents: {title: 'Live Agents', icon: 'viewColumns', lifecycle: 'own'},
  jobs: {title: 'Background Jobs', icon: 'clock', lifecycle: 'own'},
  session: {title: 'Session tree', icon: 'arrowsUpDown', lifecycle: 'own'},
  'session-activity': {title: 'Session Activity', icon: 'clock', lifecycle: 'own'},
  btw: {title: 'Side questions', icon: 'chat', lifecycle: 'own'},
  harnesses: {title: 'Harnesses', icon: 'wrench', lifecycle: 'own'},
  tools: {title: 'Tools', icon: 'wrench', lifecycle: 'pause'},
  usage: {title: 'Usage', icon: 'clock', lifecycle: 'pause'},
  'screen.updates': {title: 'Updates', icon: 'arrowUp', lifecycle: 'pause'},
  appearance: {title: 'Appearance', icon: 'wrench', lifecycle: 'pause'},
  sandbox: {title: 'Sandbox', icon: 'folder', lifecycle: 'pause'},
  'screen.sessions': {title: 'Sessions', icon: 'viewColumns', lifecycle: 'pause'},
  'screen.projects': {title: 'Projects', icon: 'folder', lifecycle: 'pause'},
  'screen.models': {title: 'Models', icon: 'viewColumns', lifecycle: 'pause'},
  'screen.agents': {title: 'Agent Definitions', icon: 'notes', lifecycle: 'pause'},
  'screen.workflows': {title: 'Workflows', icon: 'arrowsUpDown', lifecycle: 'pause'},
  profiles: {title: 'Profiles', icon: 'wrench', lifecycle: 'pause'},
  buttons: {title: 'Buttons', icon: 'script', lifecycle: 'pause'},
  peers: {title: 'Peers', icon: 'arrowsUpDown', lifecycle: 'pause'},
  'screen.peers': {title: 'Peers screen', icon: 'viewColumns', lifecycle: 'pause'},
  'remote-shell': {title: 'Remote shell', icon: 'script', lifecycle: 'pause'},
  blank: {title: 'Blank', icon: 'viewColumns', lifecycle: 'pause'},
} satisfies Record<CoreTile, {title: string; icon: TileIcon; lifecycle: TileLifecycle}>;

export function tileMetadata(id: BuiltinTile): {title: string; icon: TileIcon; lifecycle: TileLifecycle} {
  if (isCoreTile(id)) return coreCatalog[id];
  const {tile: {title, icon, lifecycle}} = extensionRegistry.tile(id)!;
  return {
    title,
    icon: icon === 'folder' || icon === 'chat' || icon === 'script' || icon === 'notes' || icon === 'viewColumns' ? icon : 'script',
    lifecycle: lifecycle === 'own' || lifecycle === 'retain' || lifecycle === 'slots' ? lifecycle : 'pause',
  };
}
