import {extensionRegistry} from '../../features/extensions/shared/api';
import './extensions';
import {peerGestures} from '../../features/peers/shared/api';
import {profileGestures} from '../../features/profiles/shared/api';
import {toolGestures} from '../../features/tools/shared/api';
import {surfaceGestures} from '../../features/surfaces/shared/api';
import {processGestures} from '../../features/process-manager/shared/api';
import {shellGestures} from '../../features/remote-shell/shared/api';

const allowlists = new Map<string, Set<string>>();
const gestureActions = new Set<string>();
for (const grants of [peerGestures, profileGestures, toolGestures, surfaceGestures, processGestures, shellGestures]) {
  for (const [tile, actions] of Object.entries<readonly string[]>(grants)) {
    let allowed = allowlists.get(tile);
    if (!allowed) allowlists.set(tile, allowed = new Set());
    for (const action of actions) {
      allowed.add(action);
      gestureActions.add(action);
    }
  }
}

export function isDetachedGestureAction(action: string): boolean {
  return gestureActions.has(action) || extensionRegistry.isGatedAction(action);
}

export function allowsDetachedGesture(tile: string, action: string): boolean {
  return gestureActions.has(action) ? allowlists.get(tile)?.has(action) === true : extensionRegistry.allowsDetachedGesture(tile, action);
}
