import {useCallback, useEffect, useRef, useState, type FormEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {
  ACCOUNTS_POLL_WAIT_MS, type AccountLoginState, type AccountProviderEntry,
  type AccountProviderKey, type AccountsApi,
} from '../shared/accounts';
import {
  applyCredentialsResult, applyLoginUpdate, applySignOutResult, beginRemoveCredential,
  beginSignOut, cancelSignOut, createAccountsState, dismissProviderFlow, groupProviders,
  isLoginRunning, isSignOutOpen, markLoginCancelled, providerKeyId, providerPresentation,
  reconcileProviders, removalActionLabel, signInActionLabel, startLoginState,
  type AccountSignOutState, type AccountTone,
} from './accountsModel';
import './accounts.css';

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

function toneClass(tone: AccountTone): string {
  switch (tone) {
    case 'ok': return 'accounts-tone-ok';
    case 'warn': return 'accounts-tone-warn';
    case 'danger': return 'accounts-tone-danger';
    case 'muted': return 'accounts-tone-muted';
  }
}

function LoginFlow({
  login,
  actionNote,
  copied,
  promptDraft,
  submittingInput,
  onPromptChange,
  onPromptSubmit,
  onOpenBrowser,
  onCopyUrl,
  onCancel,
  onDismiss,
}: {
  login: AccountLoginState;
  actionNote?: string;
  copied: boolean;
  promptDraft: string;
  submittingInput: boolean;
  onPromptChange: (value: string) => void;
  onPromptSubmit: () => void;
  onOpenBrowser: () => void;
  onCopyUrl: () => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  if (login.phase === 'starting') {
    return (
      <VStack gap={1} className="accounts-flow">
        <Text type="label" color="secondary">Waiting for the sign in URL…</Text>
        {login.progress && <Text type="supporting" color="secondary">{login.progress}</Text>}
        <HStack gap={2} wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" onClick={onCancel} />
        </HStack>
      </VStack>
    );
  }

  if (login.phase === 'browser') {
    const canSubmit = !submittingInput && promptDraft.trim().length > 0;
    const submitForm = (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      if (canSubmit) onPromptSubmit();
    };
    return (
      <VStack gap={2} className="accounts-flow">
        {login.displayUrl && (
          <>
            <pre className="accounts-url"><code>{login.displayUrl}</code></pre>
            <HStack gap={2} wrap="wrap">
              {login.hasCopyUrl && (
                <Button label={copied ? 'Copied' : 'Copy'} size="sm" variant="ghost" onClick={onCopyUrl} />
              )}
              <Button label="Open browser" size="sm" variant="primary" onClick={onOpenBrowser} />
            </HStack>
          </>
        )}
        {login.instructions && <Text type="label">{login.instructions}</Text>}
        {login.progress && <Text type="supporting" color="secondary">{login.progress}</Text>}
        {actionNote && <Text type="supporting" role="alert" className="accounts-tone-danger">{actionNote}</Text>}
        <Text type="label" color="secondary">Waiting for sign in to finish in the browser…</Text>
        {login.prompt && (
          <form onSubmit={submitForm}>
            <VStack gap={1}>
              <Text type="label">{login.prompt.message}</Text>
              <HStack gap={2} align="center" wrap="wrap">
                <StackItem size="fill">
                  <TextInput
                    label={login.prompt.message}
                    isLabelHidden
                    placeholder={login.prompt.placeholder ?? ''}
                    value={promptDraft}
                    isDisabled={submittingInput}
                    width="100%"
                    onChange={onPromptChange}
                    onEnter={() => { if (canSubmit) onPromptSubmit(); }}
                  />
                </StackItem>
                <Button
                  type="submit"
                  label="Submit"
                  size="sm"
                  variant="primary"
                  isDisabled={!canSubmit}
                />
              </HStack>
            </VStack>
          </form>
        )}
        <HStack gap={2} wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" onClick={onCancel} />
        </HStack>
      </VStack>
    );
  }

  if (login.phase === 'succeeded') {
    return (
      <VStack gap={1} className="accounts-flow">
        <Text type="label" className="accounts-tone-ok">
          {login.account ? `Signed in as ${login.account}` : 'Signed in'}
        </Text>
        <HStack gap={2} wrap="wrap">
          <Button label="Dismiss" size="sm" variant="ghost" onClick={onDismiss} />
        </HStack>
      </VStack>
    );
  }

  if (login.phase === 'failed') {
    return (
      <VStack gap={1} className="accounts-flow">
        <Text type="label" role="alert" className="accounts-tone-danger">
          {`Sign in failed: ${login.error ?? 'Unknown error'}`}
        </Text>
        <HStack gap={2} wrap="wrap">
          <Button label="Dismiss" size="sm" variant="ghost" onClick={onDismiss} />
        </HStack>
      </VStack>
    );
  }

  return (
    <VStack gap={1} className="accounts-flow">
      <Text type="label" color="secondary">Sign in cancelled</Text>
      <HStack gap={2} wrap="wrap">
        <Button label="Dismiss" size="sm" variant="ghost" onClick={onDismiss} />
      </HStack>
    </VStack>
  );
}

function SignOutFlow({
  signOut,
  onRemove,
  onCancel,
  onDismiss,
}: {
  signOut: AccountSignOutState;
  onRemove: (request: number, ticket: string) => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  if (signOut.phase === 'reading') {
    return (
      <VStack gap={1} className="accounts-flow">
        <Text type="label" color="secondary">Reading the stored sign ins…</Text>
        <HStack gap={2} wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" onClick={onCancel} />
        </HStack>
      </VStack>
    );
  }

  if (signOut.phase === 'confirm') {
    return (
      <VStack gap={2} className="accounts-flow">
        <Text type="label">Remove which sign in?</Text>
        <ul className="accounts-credentials">
          {signOut.credentials.map(credential => (
            <li key={credential.ticket}>
              <HStack gap={2} align="center" justify="between" wrap="wrap">
                <StackItem size="fill">
                  <VStack gap={0.5} className="accounts-credential-about">
                    <Text weight="semibold">{credential.label}</Text>
                    <Text type="supporting" color="secondary">{credential.detail}</Text>
                  </VStack>
                </StackItem>
                {credential.active && (
                  <Text type="supporting" className="accounts-tone-ok">In use</Text>
                )}
                <Button
                  label="Remove"
                  size="sm"
                  variant="destructive"
                  onClick={() => onRemove(signOut.request, credential.ticket)}
                />
              </HStack>
            </li>
          ))}
        </ul>
        <HStack gap={2} wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" onClick={onCancel} />
        </HStack>
      </VStack>
    );
  }

  if (signOut.phase === 'removing') {
    return (
      <VStack gap={1} className="accounts-flow">
        <Text type="label" color="secondary">Signing out…</Text>
      </VStack>
    );
  }

  return (
    <VStack gap={1} className="accounts-flow">
      <Text type="label" className={toneClass(signOut.tone)}>{signOut.message}</Text>
      <HStack gap={2} wrap="wrap">
        <Button label="Dismiss" size="sm" variant="ghost" onClick={onDismiss} />
      </HStack>
    </VStack>
  );
}

function ProviderRow({
  entry,
  login,
  signOut,
  actionNote,
  copied,
  promptDraft,
  submittingInput,
  onSignIn,
  onSignOut,
  onPromptChange,
  onPromptSubmit,
  onOpenBrowser,
  onCopyUrl,
  onCancelLogin,
  onRemoveCredential,
  onCancelSignOut,
  onDismiss,
}: {
  entry: AccountProviderEntry;
  login: AccountLoginState | undefined;
  signOut: AccountSignOutState | undefined;
  actionNote?: string;
  copied: boolean;
  promptDraft: string;
  submittingInput: boolean;
  onSignIn: () => void;
  onSignOut: () => void;
  onPromptChange: (value: string) => void;
  onPromptSubmit: () => void;
  onOpenBrowser: () => void;
  onCopyUrl: () => void;
  onCancelLogin: () => void;
  onRemoveCredential: (request: number, ticket: string) => void;
  onCancelSignOut: () => void;
  onDismiss: () => void;
}) {
  const {active, statusLabel, detail} = providerPresentation(entry);
  const signInLabel = signInActionLabel(entry, login);
  const removalLabel = signInLabel !== null ? removalActionLabel(entry) : null;
  const blocked = isSignOutOpen(signOut);

  return (
    <article className="accounts-row" aria-label={entry.name}>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <HStack gap={2} align="center" wrap="wrap">
          <VStack aria-hidden="true" className="accounts-dot" data-active={active ? 'true' : 'false'} />
          <Text weight="semibold">{entry.name}</Text>
          <Text type="supporting" className={active ? 'accounts-tone-ok' : 'accounts-tone-muted'}>
            {statusLabel}
          </Text>
        </HStack>
        {window.omgui.webAccess && (signInLabel !== null || removalLabel !== null) && (
          <HStack gap={2} align="center" wrap="wrap">
            {signInLabel !== null && (
              <Button label={signInLabel} size="sm" variant="secondary" isDisabled={blocked} onClick={onSignIn} />
            )}
            {removalLabel !== null && (
              <Button label={removalLabel} size="sm" variant="secondary" isDisabled={blocked} onClick={onSignOut} />
            )}
          </HStack>
        )}
      </HStack>
      {detail && <Text type="supporting" color="secondary">{detail}</Text>}
      {login && (
        <LoginFlow
          login={login}
          actionNote={actionNote}
          copied={copied}
          promptDraft={promptDraft}
          submittingInput={submittingInput}
          onPromptChange={onPromptChange}
          onPromptSubmit={onPromptSubmit}
          onOpenBrowser={onOpenBrowser}
          onCopyUrl={onCopyUrl}
          onCancel={onCancelLogin}
          onDismiss={onDismiss}
        />
      )}
      {signOut && (
        <SignOutFlow
          signOut={signOut}
          onRemove={onRemoveCredential}
          onCancel={onCancelSignOut}
          onDismiss={onDismiss}
        />
      )}
    </article>
  );
}

export function AccountsPanel({api}: {api?: AccountsApi}) {
  const backend = api ?? window.omgui;
  const [state, setState] = useState(() => createAccountsState());
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [promptDrafts, setPromptDrafts] = useState<Record<string, string>>({});
  const [submitting, setSubmitting] = useState<Record<string, boolean>>({});
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [actionNotes, setActionNotes] = useState<Record<string, string>>({});

  const mounted = useRef(true);
  const stateRef = useRef(state);
  stateRef.current = state;
  const listRequest = useRef(0);
  const signOutRequest = useRef(0);
  const pollControllers = useRef(new Map<string, AbortController>());
  const copyTimer = useRef<number | undefined>(undefined);

  const refreshProviders = useCallback(async (initial = false) => {
    const requestId = ++listRequest.current;
    if (initial) setLoading(true);
    else setRefreshing(true);
    try {
      const providers = await backend.accountsList();
      if (!mounted.current || requestId !== listRequest.current) return;
      setState(current => reconcileProviders(current, providers));
      setLoadError(null);
    } catch (error) {
      if (!mounted.current || requestId !== listRequest.current) return;
      setLoadError(errorMessage(error));
    } finally {
      if (mounted.current && requestId === listRequest.current) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }, [backend]);

  useEffect(() => {
    mounted.current = true;
    void refreshProviders(true);
    return () => {
      mounted.current = false;
      window.clearTimeout(copyTimer.current);
      for (const controller of pollControllers.current.values()) {
        controller.abort();
      }
      pollControllers.current.clear();
    };
  }, [refreshProviders]);

  const stopPolling = useCallback((id: string) => {
    const existing = pollControllers.current.get(id);
    if (existing) {
      existing.abort();
      pollControllers.current.delete(id);
    }
  }, []);

  const watchLogin = useCallback((key: AccountProviderKey, initial: AccountLoginState) => {
    const id = providerKeyId(key);
    stopPolling(id);
    const controller = new AbortController();
    pollControllers.current.set(id, controller);

    void (async () => {
      let current = initial;
      while (!controller.signal.aborted && mounted.current && isLoginRunning(current)) {
        let next: AccountLoginState | null;
        try {
          next = await backend.accountsLoginUpdates(current.sessionId, current.seq, ACCOUNTS_POLL_WAIT_MS);
        } catch (error) {
          if (controller.signal.aborted || !mounted.current) return;
          setState(prev => applyLoginUpdate(prev, key, {
            ...current,
            seq: current.seq + 1,
            phase: 'failed',
            prompt: null,
            error: errorMessage(error),
          }));
          break;
        }
        if (controller.signal.aborted || !mounted.current) return;
        if (!next) break;
        const previousPrompt = current.prompt?.message;
        current = next;
        setState(prev => applyLoginUpdate(prev, key, next));
        if (next.prompt && next.prompt.message !== previousPrompt) {
          setPromptDrafts(prev => ({...prev, [id]: ''}));
        }
        if (next.phase === 'succeeded') {
          void refreshProviders(false);
        }
      }
      if (pollControllers.current.get(id) === controller) {
        pollControllers.current.delete(id);
      }
    })();
  }, [backend, refreshProviders, stopPolling]);

  async function handleSignIn(key: AccountProviderKey) {
    const id = providerKeyId(key);
    setActionNotes(prev => {
      const next = {...prev};
      delete next[id];
      return next;
    });
    setPromptDrafts(prev => ({...prev, [id]: ''}));
    try {
      const initial = await backend.accountsLogin(key);
      if (!mounted.current) return;
      setState(prev => startLoginState(prev, key, initial));
      if (isLoginRunning(initial)) {
        watchLogin(key, initial);
      } else if (initial.phase === 'succeeded') {
        void refreshProviders(false);
      }
    } catch (error) {
      if (!mounted.current) return;
      setState(prev => startLoginState(prev, key, {
        sessionId: '',
        seq: 0,
        phase: 'failed',
        displayUrl: null,
        hasCopyUrl: false,
        instructions: null,
        progress: null,
        prompt: null,
        account: null,
        error: errorMessage(error),
      }));
    }
  }

  async function handleCancelLogin(key: AccountProviderKey) {
    const id = providerKeyId(key);
    const login = state.logins[id];
    stopPolling(id);
    setState(prev => markLoginCancelled(prev, key));
    if (login?.sessionId) {
      await backend.accountsLoginCancel(login.sessionId).catch(() => {});
    }
  }

  async function handleSubmitPrompt(key: AccountProviderKey) {
    const id = providerKeyId(key);
    const login = state.logins[id];
    const text = promptDrafts[id] ?? '';
    if (!login?.sessionId || !text.trim() || submitting[id]) return;
    setSubmitting(prev => ({...prev, [id]: true}));
    try {
      await backend.accountsLoginInput(login.sessionId, text);
      if (!mounted.current) return;
      setPromptDrafts(prev => ({...prev, [id]: ''}));
      setState(prev => {
        const current = prev.logins[id];
        if (!current || current.sessionId !== login.sessionId) return prev;
        return applyLoginUpdate(prev, key, {...current, prompt: null});
      });
    } catch (error) {
      if (!mounted.current) return;
      setActionNotes(prev => ({...prev, [id]: errorMessage(error)}));
    } finally {
      if (mounted.current) {
        setSubmitting(prev => ({...prev, [id]: false}));
      }
    }
  }

  async function handleOpenBrowser(key: AccountProviderKey) {
    const id = providerKeyId(key);
    const login = state.logins[id];
    if (!login?.sessionId) return;
    try {
      await backend.accountsLoginOpenUrl(login.sessionId);
      if (!mounted.current) return;
      setActionNotes(prev => {
        const next = {...prev};
        delete next[id];
        return next;
      });
    } catch (error) {
      if (!mounted.current) return;
      setActionNotes(prev => ({...prev, [id]: errorMessage(error)}));
    }
  }

  async function handleCopyUrl(key: AccountProviderKey) {
    const id = providerKeyId(key);
    const login = state.logins[id];
    if (!login?.sessionId) return;
    try {
      await backend.accountsLoginCopyUrl(login.sessionId);
      if (!mounted.current) return;
      setCopiedId(id);
      window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => {
        if (mounted.current) setCopiedId(current => (current === id ? null : current));
      }, 2_000);
    } catch (error) {
      if (!mounted.current) return;
      setActionNotes(prev => ({...prev, [id]: errorMessage(error)}));
    }
  }

  async function handleSignOut(key: AccountProviderKey) {
    const request = signOutRequest.current + 1;
    if (!beginSignOut(stateRef.current, key, request)) return;
    signOutRequest.current = request;
    setState(prev => beginSignOut(prev, key, request)?.state ?? prev);
    try {
      const credentials = await backend.accountsCredentials(key);
      if (!mounted.current) return;
      setState(prev => applyCredentialsResult(prev, key, request, {ok: true, credentials}));
    } catch (error) {
      if (!mounted.current) return;
      setState(prev => applyCredentialsResult(prev, key, request, {ok: false, error: errorMessage(error)}));
    }
  }

  async function handleRemoveCredential(key: AccountProviderKey, request: number, ticket: string) {
    if (!beginRemoveCredential(stateRef.current, key, request, ticket)) return;
    setState(prev => beginRemoveCredential(prev, key, request, ticket) ?? prev);
    try {
      const result = await backend.accountsSignOut(key, ticket);
      if (!mounted.current) return;
      setState(prev => applySignOutResult(prev, key, request, {ok: true, remainingSource: result.remainingSource}));
      void refreshProviders(false);
    } catch (error) {
      if (!mounted.current) return;
      setState(prev => applySignOutResult(prev, key, request, {ok: false, error: errorMessage(error)}));
      void refreshProviders(false);
    }
  }

  const groups = groupProviders(state.providers);

  return (
    <section className="accounts-panel" aria-label="Accounts and sign-in">
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <Heading level={2}>Accounts</Heading>
        <Button
          label="Refresh"
          size="sm"
          variant="secondary"
          isLoading={refreshing}
          isDisabled={loading}
          onClick={() => void refreshProviders(false)}
        />
      </HStack>
      {!window.omgui.webAccess && <Text as="p" type="supporting">Manage sign-in on the desktop computer.</Text>}

      {loading && state.providers.length === 0 ? (
        <Text as="p" role="status" color="secondary">Reading sign in status…</Text>
      ) : loadError && state.providers.length === 0 ? (
        <VStack gap={2} hAlign="start">
          <Text as="p" role="alert" className="accounts-tone-danger">{loadError}</Text>
          <Button label="Retry" size="sm" variant="secondary" onClick={() => void refreshProviders(true)} />
        </VStack>
      ) : (
        <>
          {loadError && (
            <Text as="p" role="alert" type="supporting" className="accounts-tone-danger">{loadError}</Text>
          )}
          {groups.length === 0 ? (
            <Text as="p" color="secondary">No providers</Text>
          ) : (
            <VStack gap={3} className="accounts-groups">
              {groups.map(group => (
                <Card key={group.harnessName}>
                  <section className="accounts-group" aria-label={group.harnessName}>
                    <Heading level={3}>{group.harnessName}</Heading>
                    <VStack gap={3}>
                      {group.entries.map(entry => {
                        const id = providerKeyId(entry.key);
                        return (
                          <ProviderRow
                            key={id}
                            entry={entry}
                            login={state.logins[id]}
                            signOut={state.signOuts[id]}
                            actionNote={actionNotes[id]}
                            copied={copiedId === id}
                            promptDraft={promptDrafts[id] ?? ''}
                            submittingInput={!!submitting[id]}
                            onSignIn={() => void handleSignIn(entry.key)}
                            onSignOut={() => void handleSignOut(entry.key)}
                            onPromptChange={value => setPromptDrafts(prev => ({...prev, [id]: value}))}
                            onPromptSubmit={() => void handleSubmitPrompt(entry.key)}
                            onOpenBrowser={() => void handleOpenBrowser(entry.key)}
                            onCopyUrl={() => void handleCopyUrl(entry.key)}
                            onCancelLogin={() => void handleCancelLogin(entry.key)}
                            onRemoveCredential={(request, ticket) => void handleRemoveCredential(entry.key, request, ticket)}
                            onCancelSignOut={() => setState(prev => cancelSignOut(prev, entry.key))}
                            onDismiss={() => setState(prev => dismissProviderFlow(prev, entry.key))}
                          />
                        );
                      })}
                    </VStack>
                  </section>
                </Card>
              ))}
            </VStack>
          )}
        </>
      )}
    </section>
  );
}
