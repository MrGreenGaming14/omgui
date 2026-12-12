import {useEffect, useMemo, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Card} from '@astryxdesign/core/Card';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {SessionRow} from '../shared/api';
import type {SessionExportFormat} from '../shared/sessions';
import {sessionTitle, type HistoryState} from './history';
import {SessionActionDialog, type SessionAction} from './SessionActionDialog';
import {
  canExportNativeSession,
  filterSessions,
  formatSessionMeta,
  resolveExportTarget,
} from './sessionsScreenModel';

interface SessionsScreenProps {
  history: HistoryState;
  rows: readonly SessionRow[];
  hasDelegated: boolean;
  showDelegated: boolean;
  onShowDelegated: (show: boolean) => void;
  pins: ReadonlySet<string> | null;
  activeSessionId: string | null;
  onSelectSession: (id: string) => void;
  onNewSession: () => void;
  onPinSession: (id: string, pinned: boolean) => Promise<void>;
  onSessionChanged: (kind: SessionAction['kind'], id: string) => void;
  onRefresh: () => void;
}

type TransferNotice = {
  message: string;
  error?: boolean;
};

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

export function SessionsScreen({
  history,
  rows,
  hasDelegated,
  showDelegated,
  onShowDelegated,
  pins,
  activeSessionId,
  onSelectSession,
  onNewSession,
  onPinSession,
  onSessionChanged,
  onRefresh,
}: SessionsScreenProps) {
  const [query, setQuery] = useState('');
  const [action, setAction] = useState<SessionAction>();
  const [exportTargetId, setExportTargetId] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [exporting, setExporting] = useState<SessionExportFormat | null>(null);
  const [notice, setNotice] = useState<TransferNotice>();
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const filtered = useMemo(() => filterSessions(rows, query, pins), [pins, query, rows]);
  const exportTarget = useMemo(
    () => resolveExportTarget(rows, activeSessionId, exportTargetId),
    [activeSessionId, exportTargetId, rows],
  );
  const transferBusy = importing || exporting !== null;

  async function handleImport() {
    if (transferBusy) return;
    setImporting(true);
    setNotice(undefined);
    try {
      const result = await window.omgui.importSession();
      if (!result) return;
      setNotice({message: `Imported session ${result.id}.`});
      onRefresh();
      onSelectSession(result.id);
    } catch (error) {
      setNotice({message: `Can't import: ${errorMessage(error)}`, error: true});
    } finally {
      setImporting(false);
    }
  }

  async function handleExport(sessionId: string, format: SessionExportFormat) {
    if (transferBusy) return;
    setExportTargetId(sessionId);
    setExporting(format);
    setNotice(undefined);
    try {
      const result = await window.omgui.exportSession(sessionId, format);
      if (!result) return;
      setNotice({message: `Exported to ${result.path}`});
    } catch (error) {
      setNotice({message: `Can't export: ${errorMessage(error)}`, error: true});
    } finally {
      setExporting(null);
    }
  }

  return (
    <VStack as="section" aria-label="Sessions" className="standalone-sessions" gap={3}>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <HStack gap={2} align="center">
          <Heading level={2}>Sessions</Heading>
          <Badge label={rows.length} />
        </HStack>
        <HStack gap={2} align="center" wrap="wrap">
          <Button label="New session" size="sm" variant="secondary" onClick={onNewSession} />
          <Button
            label="Import native session…"
            size="sm"
            variant="primary"
            isLoading={importing}
            isDisabled={transferBusy}
            onClick={() => void handleImport()}
          />
          <Button label="Refresh" size="sm" variant="ghost" onClick={onRefresh} />
        </HStack>
      </HStack>

      <Card>
        <VStack gap={2}>
          <Heading level={3}>Import and export</Heading>
          <Text as="p" type="supporting" color="secondary">
            Import an omp, Claude Code, Codex, or OpenCode session file, or export a session using a native file dialog.
          </Text>
          {exportTarget ? (
            <HStack gap={2} align="center" justify="between" wrap="wrap">
              <StackItem size="fill">
                <Text type="supporting" color="secondary">
                  Selected for export: {sessionTitle(exportTarget)}
                  {exportTarget.harness ? ` (${exportTarget.harness})` : ''}
                </Text>
              </StackItem>
              <HStack gap={2} wrap="wrap">
                <Button
                  label="Export native file…"
                  size="sm"
                  variant="secondary"
                  isLoading={exporting === 'native'}
                  isDisabled={transferBusy || !canExportNativeSession(exportTarget)}
                  onClick={() => void handleExport(exportTarget.id, 'native')}
                />
                <Button
                  label="Export XML (debug)…"
                  size="sm"
                  variant="secondary"
                  isLoading={exporting === 'xml'}
                  isDisabled={transferBusy}
                  onClick={() => void handleExport(exportTarget.id, 'xml')}
                />
              </HStack>
            </HStack>
          ) : (
            <Text type="supporting" color="secondary">
              Open a session or choose Export on a row below to export it.
            </Text>
          )}
          {notice && (
            <VStack role={notice.error ? 'alert' : 'status'}
              style={notice.error ? {color: 'var(--color-text-error)'} : undefined}>
              <Text type="supporting" color={notice.error ? 'inherit' : 'secondary'}>{notice.message}</Text>
            </VStack>
          )}
        </VStack>
      </Card>

      <VStack gap={2}>
        <TextInput
          label="Search sessions"
          isLabelHidden
          placeholder="Search sessions by title, project, or harness…"
          value={query}
          width="100%"
          onChange={setQuery}
        />
        {hasDelegated && <CheckboxInput size="sm" label="Show delegated sessions"
          value={showDelegated} onChange={onShowDelegated} />}

        {history.status === 'loading' && rows.length === 0 && (
          <Text role="status" type="supporting" color="secondary">Loading sessions…</Text>
        )}
        {history.status === 'error' && (
          <HStack gap={2} align="center" wrap="wrap">
            <VStack role="alert" style={{color: 'var(--color-text-error)'}}>
              <Text type="supporting" color="inherit">Could not load sessions. {history.detail}</Text>
            </VStack>
            <Button label="Retry" size="sm" variant="secondary" onClick={onRefresh} />
          </HStack>
        )}
        {history.status !== 'loading' && filtered.length === 0 ? (
          <Text color="secondary">
            {query.trim() ? 'No matching sessions.' : 'No sessions yet.'}
          </Text>
        ) : (
          <List edge="flush" density="compact" hasDividers>
            {filtered.map(row => {
              const title = sessionTitle(row);
              const isPinned = Boolean(pins?.has(row.id));
              const isActive = row.id === activeSessionId;
              return (
                <ListItem
                  key={row.id}
                  isSelected={isActive}
                  label={<Text weight={isActive ? 'semibold' : undefined}>{title}</Text>}
                  description={formatSessionMeta(row, now, isPinned)}
                  endContent={
                    <HStack gap={1} align="center" wrap="wrap">
                      <Button label="Open" size="sm" variant="ghost" onClick={() => onSelectSession(row.id)} />
                      <Button
                        label={isPinned ? 'Unpin' : 'Pin'}
                        size="sm"
                        variant="ghost"
                        isDisabled={!pins}
                        onClick={() => void onPinSession(row.id, !isPinned)}
                      />
                      <Button label="Move…" size="sm" variant="ghost" onClick={() => setAction({kind: 'move', row})} />
                      <Button label="Rename…" size="sm" variant="ghost" onClick={() => setAction({kind: 'rename', row})} />
                      <Button
                        label="Export…"
                        size="sm"
                        variant="ghost"
                        isDisabled={transferBusy || !canExportNativeSession(row)}
                        onClick={() => void handleExport(row.id, 'native')}
                      />
                      <Button label="Delete…" size="sm" variant="ghost" onClick={() => setAction({kind: 'delete', row})} />
                    </HStack>
                  }
                />
              );
            })}
          </List>
        )}
      </VStack>

      {action && (
        <SessionActionDialog
          action={action}
          onChanged={onSessionChanged}
          onClose={() => setAction(undefined)}
        />
      )}
    </VStack>
  );
}
