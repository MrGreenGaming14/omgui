import type {UsageSelection} from './usageModel';

export type {UsageSelection};

export interface UsageSummaryProps {
  onOpen: (selection?: UsageSelection) => void;
  onAccounts: () => void;
  compact?: boolean;
}
