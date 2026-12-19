import {createContext, useContext, useEffect, useMemo, type ReactNode} from 'react';
import type {Transcript} from '../../transcript/shared/api';
import type {BusySendMode} from '../../preferences/shared/api';
import type {ComposerControlAccess} from '../../session-controls/shared/api';
import type {DraftStore} from './draftStore';
import type {Draft} from './promptDraft';
import type {createSessionOperations} from './sessionOperations';
import type {useDraftLaunch} from './useDraftLaunch';
import {reconcileOutgoing} from './outgoing';

type Operations = ReturnType<typeof createSessionOperations>;

interface ComposerOptions {
  id: string | null;
  project?: string | null;
  openRules: () => void;
  openProjects: () => void;
  commandSearch: ReactNode;
  onControlAccess?: (access: ComposerControlAccess | undefined) => void;
  harness?: string | null;
  drafts: DraftStore;
  updateDraft: (session: string | null, draft: Draft) => void;
  operations: Operations;
  operation: ReturnType<Operations['get']>;
  newSession: ReturnType<typeof useDraftLaunch>;
  mobile: boolean;
  waiting: boolean;
  composerControls?: ReactNode;
  busyMessageMode: BusySendMode;
}

export const ComposerContext = createContext<ComposerOptions | null>(null);

export function useComposer() {
  return useContext(ComposerContext)!;
}

export function useOutgoing(messages: Transcript['messages'] | undefined) {
  const {id, operation, operations} = useComposer();
  const outgoing = operation?.outgoing;
  const projection = useMemo(() => outgoing?.length ? reconcileOutgoing(messages ?? [], outgoing) : undefined,
    [messages, outgoing]);
  useEffect(() => {
    if (id && outgoing && projection?.complete) operations.clearOutgoing(id, outgoing);
  }, [id, outgoing, projection, operations]);
  return projection?.messages ?? messages;
}

export function useConversationStatus({data, error}: {data?: Transcript; error?: string}) {
  const {operation, waiting} = useComposer();
  const needsDecision = data?.decisions.some(decision => decision.status !== 'cancelled');
  const needsInput = Boolean(needsDecision || (data?.working && data.status === 'Waiting') || (!data && waiting));
  const status = error ? 'Unavailable' : data?.disconnect ? 'Disconnected' : needsInput ? 'Needs you'
    : operation?.interrupt || operation?.send || data?.working ? undefined : data?.status.trim();
  return {needsDecision, needsInput, status};
}
