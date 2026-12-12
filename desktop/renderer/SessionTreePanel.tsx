import {useState, type CSSProperties} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {RewindResult, SessionTreeRow} from '../shared/sessionActivity';
import {errorMessage, toggleSessionCollapsed, usePanelNavigationGuard, useSessionSnapshot, visibleTreeRows} from './sessionActivityModel';
import './sessionActivity.css';

const loadTree = (id: string) => window.omgui.sessionTree(id);

interface SessionTreeProps {
  sessionId: string | null;
  shown: boolean;
  onSelectSession: (sessionId: string) => void;
  onForked: (newSessionId: string) => void;
  onRewound: (sessionId: string, result: RewindResult) => void;
}

export function SessionTreePanel(props: SessionTreeProps) {
  return <SessionTreeContent key={props.sessionId ?? ''} {...props} />;
}

function SessionTreeContent({sessionId, shown, onSelectSession, onForked, onRewound}: SessionTreeProps) {
  // A newly created descendant isn't present in the current rows yet.
  const {current, refresh} = useSessionSnapshot(sessionId, shown, loadTree, 'all');
  const canNavigate = usePanelNavigationGuard();
  const [collapsedIds, setCollapsedIds] = useState<ReadonlySet<string>>(() => new Set());
  const [busyRowId, setBusyRowId] = useState<string>();
  const [confirmRewind, setConfirmRewind] = useState<SessionTreeRow>();
  const [statusMessage, setStatusMessage] = useState<string>();
  const [actionError, setActionError] = useState<string>();

  const forkAt = async (row: SessionTreeRow) => {
    if (!sessionId || row.turnNodeId === undefined) return;
    setActionError(undefined);
    setStatusMessage(undefined);
    setBusyRowId(row.rowId);
    try {
      const forkedId = await window.omgui.sessionTreeFork(sessionId, row.turnNodeId);
      if (canNavigate.current) onForked(forkedId);
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setBusyRowId(undefined);
    }
  };

  const rewindTo = async (row: SessionTreeRow) => {
    if (!sessionId || row.turnNodeId === undefined) return;
    setActionError(undefined);
    setStatusMessage(undefined);
    setBusyRowId(row.rowId);
    try {
      const result = await window.omgui.sessionTreeRewind(sessionId, row.turnNodeId);
      setConfirmRewind(undefined);
      if (canNavigate.current) onRewound(sessionId, result);
      if (result.status === 'recovery') {
        setStatusMessage(result.message ?? 'Rewind fell back to a new draft; original session preserved.');
      } else {
        setStatusMessage(result.message ?? 'Rewound session to selected turn.');
      }
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setBusyRowId(undefined);
    }
  };

  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Session tree">
        <Heading level={2}>Session tree</Heading>
        <Text color="secondary">Select a session to view its branches and turns.</Text>
      </section>
    );
  }

  const rows = current.snapshot ? visibleTreeRows(current.snapshot.rows, collapsedIds) : [];

  return (
    <section className="activity-tile" aria-label="Session tree">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Session tree</Heading>
        <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
      </HStack>

      {(current.error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">
          {actionError ?? current.error}
        </Text>
      )}
      {statusMessage && (
        <Text type="supporting" color="secondary" role="status">
          {statusMessage}
        </Text>
      )}

      {!current.snapshot && !current.error ? (
        <Spinner label="Loading session tree…" />
      ) : rows.length === 0 ? (
        <Text color="secondary">No branches or turns recorded yet.</Text>
      ) : (
        <VStack gap={1} className="tree-list">
          {rows.map(row => {
            const style = {'--tree-depth': row.depth} as CSSProperties;
            const collapsed = row.kind === 'session' && collapsedIds.has(row.sessionId);
            const busy = busyRowId !== undefined;

            return (
              <section
                key={row.rowId}
                className="tree-row"
                style={style}
                data-kind={row.kind}
                data-current={row.isCurrent ? 'true' : undefined}
                data-on-path={row.onPath ? 'true' : undefined}
              >
                <StackItem size="fill">
                  <HStack gap={2} vAlign="center">
                    {row.kind === 'session' && row.hasChildren && (
                      <Button
                        size="sm"
                        variant="ghost"
                        isIconOnly
                        icon={<Icon icon={collapsed ? 'chevronRight' : 'chevronDown'} size="sm" />}
                        label={collapsed ? `Expand ${row.label}` : `Collapse ${row.label}`}
                        aria-expanded={!collapsed}
                        onClick={() => setCollapsedIds(prev => toggleSessionCollapsed(prev, row.sessionId))}
                      />
                    )}
                    <StackItem size="fill">
                      <Text
                        type={row.kind === 'forkPoint' ? 'supporting' : 'inherit'}
                        color={row.kind === 'forkPoint' ? 'secondary' : 'inherit'}
                        className="tree-row-label"
                        maxLines={2}
                      >
                        {row.label}
                      </Text>
                    </StackItem>
                    {row.kind === 'session' && row.harness && (
                      <Text type="supporting" color="secondary">
                        {row.harness}
                      </Text>
                    )}
                    {row.kind === 'session' && row.delegated && (
                      <Text type="supporting" color="secondary">
                        agent
                      </Text>
                    )}
                  </HStack>
                </StackItem>

                <HStack gap={1} vAlign="center">
                  {row.kind === 'session' && !row.isCurrent && (
                    <Button
                      size="sm"
                      variant="secondary"
                      label="Open"
                      isDisabled={busy}
                      onClick={() => onSelectSession(row.sessionId)}
                    />
                  )}
                  {row.kind === 'turn' && row.turnNodeId !== undefined && (
                    <>
                      <Button
                        size="sm"
                        variant="ghost"
                        label={busyRowId === row.rowId ? 'Working…' : 'Fork'}
                        isDisabled={busy}
                        onClick={() => void forkAt(row)}
                      />
                      <Button
                        size="sm"
                        variant="ghost"
                        label="Rewind"
                        isDisabled={busy}
                        onClick={() => setConfirmRewind(row)}
                      />
                    </>
                  )}
                </HStack>
              </section>
            );
          })}
        </VStack>
      )}

      {confirmRewind && (
        <Dialog
          isOpen
          aria-label="Rewind session"
          purpose="info"
          width="min(90vw, 27rem)"
          onOpenChange={open => { if (!open && !busyRowId) setConfirmRewind(undefined); }}
        >
          <DialogHeader
            title="Rewind session"
            onOpenChange={open => { if (!open && !busyRowId) setConfirmRewind(undefined); }}
          />
          <VStack gap={3}>
            <Text>
              Rewind to turn “{confirmRewind.label}”? Turns after this point will be discarded and that prompt restored to your composer.
            </Text>
            <HStack gap={2} hAlign="end">
              <Button
                size="sm"
                variant="secondary"
                label="Cancel"
                isDisabled={Boolean(busyRowId)}
                onClick={() => setConfirmRewind(undefined)}
              />
              <Button
                size="sm"
                variant="destructive"
                label={busyRowId === confirmRewind.rowId ? 'Rewinding…' : 'Rewind'}
                isDisabled={Boolean(busyRowId)}
                onClick={() => void rewindTo(confirmRewind)}
              />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </section>
  );
}
