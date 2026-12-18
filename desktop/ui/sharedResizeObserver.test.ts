import assert from 'node:assert/strict';
import {test} from 'node:test';
import {reducedMotion} from './motion';
import {appendMount} from './resizeOwners';
import {isResizeObserved, observeResize, observeResizeAfterLayout, splitFirstResizeDelivery, unobserveResize} from './sharedResizeObserver';

test('explicit motion settings override the system preference in either direction', () => {
  const reduce = () => ({matches: true});
  const animate = () => ({matches: false});
  assert.equal(reducedMotion(null, reduce), true);
  assert.equal(reducedMotion(null, animate), false);
  assert.equal(reducedMotion('false', reduce), false);
  assert.equal(reducedMotion('true', animate), true);
});

function createDocument() {
  const observers: Observer[] = [];
  class Observer {
    readonly elements = new Set<Element>();
    disconnected = false;
    constructor(readonly notify: (entries: ResizeObserverEntry[]) => void) { observers.push(this); }
    observe(element: Element) { this.elements.add(element); }
    unobserve(element: Element) { this.elements.delete(element); }
    disconnect() { this.disconnected = true; }
    deliver() { this.notify([...this.elements].map(target => ({target} as ResizeObserverEntry))); }
  }
  const ownerDocument = {defaultView: {ResizeObserver: Observer},
    createTreeWalker: (currentNode: Element) => ({currentNode, nextNode: () => null})};
  const element = () => ({ownerDocument}) as unknown as HTMLElement;
  return {observers, element};
}

test('resize delivery follows a tile across documents and disconnects each idle observer', () => {
  const main = createDocument();
  const popup = createDocument();
  const mount = main.element();
  const header = popup.element();
  const events: Element[] = [];
  const callback = ({target}: ResizeObserverEntry) => events.push(target);
  const stop = observeResize(mount, callback);
  const duplicate = observeResize(mount, callback);
  observeResize(header, callback);
  assert.deepEqual(events, [mount, mount, header]);
  events.length = 0;
  main.observers[0].deliver();
  assert.deepEqual(events, [mount]);
  popup.observers[0].deliver();
  assert.deepEqual(events, [mount, header]);
  stop();
  stop();
  assert.ok(isResizeObserved(mount));
  header.append = element => Object.assign(element, {ownerDocument: header.ownerDocument});
  appendMount(header, mount);
  assert.ok(main.observers[0].disconnected);
  events.length = 0;
  popup.observers[0].deliver();
  assert.deepEqual(events, [header, mount]);
  unobserveResize(header);
  assert.ok(!popup.observers[0].disconnected);
  duplicate();
  assert.ok(!isResizeObserved(mount));
  assert.ok(popup.observers[0].disconnected);
});

test('shared targets measure after layout and group the first resize delivery', async () => {
  const {element, observers} = createDocument();
  const target = element();
  const calls: string[] = [];
  const onResize = splitFirstResizeDelivery(() => calls.push('first'), () => calls.push('later'));
  const stop = observeResizeAfterLayout(target, onResize);
  const cancel = observeResizeAfterLayout(target, () => calls.push('cancelled'));
  const stopShared = observeResizeAfterLayout(target, entry => calls.push(entry ? 'resize' : 'shared'));
  cancel!();
  assert.deepEqual(calls, []);
  await Promise.resolve();
  assert.deepEqual(calls, ['shared']);
  observers[0].deliver();
  onResize();
  await Promise.resolve();
  observers[0].deliver();
  assert.deepEqual(calls, ['shared', 'first', 'resize', 'later', 'resize']);
  stop!();
  stopShared!();
});
