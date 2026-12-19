import type {PendingDecision} from '../../../app/shared/api';

export interface DecisionCardsProps {
  decisions: readonly PendingDecision[];
  onAnswer: (id: string, values: string[], reason: string) => Promise<void>;
}
