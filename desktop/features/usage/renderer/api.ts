import type {UsageProvider, UsageAccount} from '../shared/api';

export interface UsageSummaryProps {
  onOpen: (selection?: UsageSelection) => void;
  onAccounts: () => void;
  compact?: boolean;
}

export interface UsageSelection {
  provider: UsageProvider;
  account: UsageAccount;
}
