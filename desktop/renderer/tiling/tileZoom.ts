import {zoomDirection} from '../keymap';

type Zoom = (direction: 1 | -1) => void;
const zoomTargets = new WeakMap<HTMLElement, Zoom>();
const targetSelector = '[data-tile-zoom-target]';
const scaleProperty = '--omgui-tile-zoom';

export function stepTileScale(node: HTMLElement, direction: 1 | -1) {
  const current = Number(node.style.getPropertyValue(scaleProperty)) || 100;
  const next = Math.max(50, Math.min(200, current + 10 * direction));
  if (next === current) return;
  node.style.setProperty(scaleProperty, String(next));
}

export function zoomTile(mount: HTMLElement, direction: 1 | -1) {
  const target = mount.querySelector<HTMLElement>(targetSelector);
  const zoom = target && zoomTargets.get(target);
  if (zoom) zoom(direction);
  else stepTileScale(mount, direction);
}

export function bindZoomKeys(node: HTMLElement, zoom: Zoom, insideOwnDialog = false) {
  function onKeyDown(event: KeyboardEvent) {
    const direction = zoomDirection(event, insideOwnDialog ? node.closest<HTMLDialogElement>('dialog[open]') : null);
    if (!direction) return;
    event.preventDefault();
    // Keep the chord out of editors and live surfaces without blocking ordinary input.
    event.stopPropagation();
    zoom(direction);
  }
  node.addEventListener('keydown', onKeyDown, true);
  return () => node.removeEventListener('keydown', onKeyDown, true);
}

/** Chat and Surfaces supply native zoom so their controls and shortcuts agree. */
export function bindTileZoom(node: HTMLElement, zoom: Zoom, insideOwnDialog = false) {
  node.setAttribute('data-tile-zoom-target', '');
  zoomTargets.set(node, zoom);
  const unbind = bindZoomKeys(node, zoom, insideOwnDialog);
  return () => {
    unbind();
    zoomTargets.delete(node);
    node.removeAttribute('data-tile-zoom-target');
  };
}
