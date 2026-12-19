import type {AgentItem} from '../shared/api';

export {useDelegatedChildren} from './sessionActivityModel';

export type DelegatedChild = Pick<AgentItem, 'nodeId' | 'title' | 'harness' | 'summary' | 'waitingForInput' |
  'statusLabel' | 'canStop' | 'running' | 'output'> & {childSessionId: string; delegatedAccess: string};
