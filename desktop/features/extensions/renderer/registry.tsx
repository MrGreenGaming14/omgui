import {useMemo, useSyncExternalStore, type ComponentType, type ReactNode} from 'react';
import {Text} from '@astryxdesign/core/Text';
import {extensionRegistry, type ExtensionRegistry} from '../shared/api';
import type {ExtensionSlotProps} from './api';
import {ExtensionFrame} from './ExtensionFrame';

type SlotComponent = ComponentType<Omit<ExtensionSlotProps, 'slot'>>;
interface RendererExtension {
  id: string;
  tiles?(sessionId: string | null): Record<string, () => ReactNode>;
  slots?: Record<string, SlotComponent>;
  notices?: Record<string, (text: string) => string>;
}

export function extensionRenderers(extensions: readonly RendererExtension[], registry: ExtensionRegistry = extensionRegistry) {
  const slots = new Map<string, SlotComponent>();
  for (const extension of extensions) {
    const manifest = registry.get(extension.id);
    if (!manifest) throw new Error('Unregistered extension: ' + extension.id);
    for (const [role, label] of Object.entries(extension.notices ?? {})) registry.registerNoticeLabel(extension.id, role, label);
    for (const {id} of manifest.contributes.slots ?? []) {
      const component = extension.slots?.[id];
      if (!component) throw new Error('Missing slot renderer: ' + id);
      slots.set(id, component);
    }
  }

  function ExtensionSlot({slot, sessionId, notice, empty}: ExtensionSlotProps) {
    useSyncExternalStore(registry.subscribe, registry.snapshot, registry.snapshot);
    const items = Array.from(registry.slots(slot));
    if (!items.length) return empty ?? null;
    return items.map(({id}, index) => {
      const Component = slots.get(id);
      return Component && <Component key={id} sessionId={sessionId} notice={notice} empty={index === items.length - 1 ? empty : undefined} />;
    });
  }

  function tileRenderers(sessionId: string | null) {
    const renderers = new Map<string, () => ReactNode>();
    for (const extension of extensions) {
      if (!registry.isEnabled(extension.id)) continue;
      const views = extension.tiles?.(sessionId);
      for (const tile of registry.get(extension.id)!.contributes.tiles ?? []) {
        if (tile.view.kind === 'frame') {
          renderers.set(tile.id, () => <ExtensionFrame tile={tile.id} registry={registry} />);
          continue;
        }
        const render = views?.[tile.view.entry];
        if (!render) throw new Error('Missing tile renderer: ' + tile.id);
        renderers.set(tile.id, render);
      }
    }
    return (tile: string) => {
      const render = renderers.get(tile);
      return render ? render() : <Text role="status">This extension is disabled.</Text>;
    };
  }
  function useExtensionTiles(sessionId: string | null) {
    const revision = useSyncExternalStore(registry.subscribe, registry.snapshot, registry.snapshot);
    return useMemo(() => tileRenderers(sessionId), [sessionId, revision]);
  }
  return {ExtensionSlot, useExtensionTiles};
}
