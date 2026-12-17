type View = Window & typeof globalThis;
type Callback = (entry: ResizeObserverEntry) => void;
type Group = {
  view: View;
  observer: ResizeObserver;
  size: number;
};
type Target = {group?: Group; callbacks: Map<Callback, number>};

const groups = new WeakMap<View, Group>();
export const targets = new WeakMap<Element, Target>();

export function release(element: Element, target: Target) {
  const group = target.group;
  if (!group) return;
  group.observer.unobserve(element);
  target.group = undefined;
  if (--group.size === 0) {
    group.observer.disconnect();
    groups.delete(group.view);
  }
}

export function watch(element: Element, target: Target) {
  const view = element.ownerDocument.defaultView;
  if (target.group?.view === view) return;
  release(element, target);
  if (!view?.ResizeObserver) return;
  let group = groups.get(view);
  if (!group) {
    const observer = new view.ResizeObserver(entries => {
      for (const entry of entries) {
        const current = targets.get(entry.target);
        if (!current || current.group !== group) continue;
        for (const callback of [...current.callbacks.keys()]) callback(entry);
      }
    });
    group = {view, observer, size: 0};
    groups.set(view, group);
  }
  target.group = group;
  group.size++;
  group.observer.observe(element);
}

export function appendMount(slot: HTMLElement, mount: HTMLElement) {
  const moved = mount.ownerDocument !== slot.ownerDocument;
  slot.append(mount);
  if (!moved) return;
  const walker = mount.ownerDocument.createTreeWalker(mount);
  do {
    const element = walker.currentNode as Element;
    const target = targets.get(element);
    if (target) watch(element, target);
  } while (walker.nextNode());
}
