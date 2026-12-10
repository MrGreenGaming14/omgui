import {memo, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {SessionRow} from '../shared/api';
import {sessionTitle, type HistoryState, type SessionSections} from './history';
import {UsageSummary} from './Usage';
import type {UsageSelection} from './usageModel';
import {UpdatesButton} from './Updates';

export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings';

interface SidebarProps {
  history: HistoryState;
  sections: SessionSections;
  search: string;
  searching: boolean;
  onSearch: (query: string) => void;
  onSetProjectExpanded: (project: string, open: boolean) => void;
  pins: ReadonlySet<string> | null;
  pinError: string | null;
  onPin: (id: string, pinned: boolean) => Promise<void>;
  onRetryPins: () => void;
  selection: string | null;
  newSessionIcon: ReactNode;
  onSelect: (id: string | null) => void;
  onRetry: () => void;
  onOpenPage: (page: SidebarPage, selection?: UsageSelection) => void;
  onClose?: () => void;
}

export const Sidebar = memo(function Sidebar({
  history, sections: {pinned, projects, recent}, search, searching, onSearch, onSetProjectExpanded,
  pins, pinError, onPin, onRetryPins, selection, newSessionIcon, onSelect, onRetry, onOpenPage, onClose,
}: SidebarProps) {

  function sessionRow(row: SessionRow) {
    const title = sessionTitle(row);
    const isPinned = pins?.has(row.id);
    const project = isPinned ? row.project?.trim() : null;
    const label = project ? `${title} · ${project}` : title;
    const action = isPinned ? 'Unpin' : 'Pin';
    return (
      <HStack key={row.id} className="session-entry" gap={0} vAlign="center">
        <StackItem size="fill">
          <Button label={label} tooltip={row.waiting ? `${label} · Needs you` : undefined}
            aria-current={row.id === selection ? 'true' : undefined} onClick={() => onSelect(row.id)}
            className={project ? 'session-row pinned-project-row' : 'session-row'} variant="ghost" size="sm" width="100%">
            <HStack gap={2} vAlign="center" className="row-label">
              <StackItem size="fill">
                <VStack gap={0}>
                  <Text maxLines={1} hasTruncateTooltip={false} weight={row.id === selection ? 'semibold' : undefined}>{title}</Text>
                  {project && <Text type="supporting" color="secondary" maxLines={1}>{project}</Text>}
                </VStack>
              </StackItem>
              {row.waiting && <Icon icon="warning" color="warning" size="xsm" aria-hidden />}
            </HStack>
          </Button>
        </StackItem>
        {pins && <Button label={action} aria-label={`${action} ${label}`} variant="ghost" size="sm" className="session-pin"
          clickAction={() => onPin(row.id, !pins.has(row.id))} />}
      </HStack>
    );
  }

  return (
    <VStack className="session-sidebar" role="navigation" aria-label="Sessions" gap={2}>
      <VStack gap={2} className="sidebar-top">
        <HStack gap={2} vAlign="center">
          <i className="local-dot" aria-hidden />
          <StackItem size="fill">
            <VStack gap={0}>
              <Text weight="semibold">This computer</Text>
              <Text type="supporting" color="secondary">Local workspace</Text>
            </VStack>
          </StackItem>
          {onClose && <Button label="Close sessions" isIconOnly icon={<Icon icon="close" size="sm" />} variant="ghost" onClick={onClose} />}
        </HStack>
        <Button
          label="New session"
          variant="ghost"
          className="new-session"
          icon={newSessionIcon}
          width="100%"
          onClick={() => onSelect(null)}
        />
        <label className="session-search">
          <Icon icon="search" size="sm" color="secondary" aria-hidden />
          <input type="search" aria-label="Search sessions" placeholder="Search" value={search} onChange={event => onSearch(event.target.value)} />
        </label>
      </VStack>
      <section className="sidebar-list" aria-label="Session history">
        {history.status === 'loading' && <Text type="supporting" color="secondary" role="status" className="rail-caption">Loading sessions…</Text>}
        {history.status === 'error' && (
          <VStack gap={1} className="rail-caption">
            <Text type="supporting" role="alert">Could not load sessions.</Text>
            <Button label="Retry" size="sm" variant="secondary" onClick={onRetry} />
          </VStack>
        )}
        {pinError && <VStack gap={1} className="rail-caption">
          <Text type="supporting" role="alert">{pinError}</Text>
          {!pins && <Button label="Retry pins" size="sm" onClick={onRetryPins} />}
        </VStack>}
        {pinned.length > 0 && (
          <section aria-label="Pinned" className="rail-group">
            <Text as="h2" type="supporting" color="secondary" className="rail-caption">Pinned</Text>
            <VStack gap={0.5}>{pinned.map(sessionRow)}</VStack>
          </section>
        )}
        {projects.length > 0 && (
          <section aria-label="Projects" className="rail-group">
            <Text as="h2" type="supporting" color="secondary" className="rail-caption">Projects</Text>
            {projects.map(({project, rows, active, open}) => {
              return (
                <section key={project} className="project-group" aria-label={project}>
                  <Button label={project} variant="ghost" size="sm" width="100%"
                    className="session-row project-row" data-active={active ? 'true' : undefined}
                    aria-expanded={open} isDisabled={searching}
                    onClick={() => onSetProjectExpanded(project, !open)}
                  >
                    <HStack gap={2} vAlign="center" className="row-label">
                      <svg className="folder-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M20 20H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.7.9l.8 1.2a2 2 0 0 0 1.7.9H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2Z" /></svg>
                      <StackItem size="fill"><Text maxLines={1} hasTruncateTooltip={false}>{project}</Text></StackItem>
                      <Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" aria-hidden />
                    </HStack>
                  </Button>
                  {open && <VStack gap={0.5} className="project-sessions">{rows.map(sessionRow)}</VStack>}
                </section>
              );
            })}
          </section>
        )}
        {recent.length > 0 && (
          <section aria-label="Recents" className="rail-group">
            <Text as="h2" type="supporting" color="secondary" className="rail-caption">Recents</Text>
            <VStack gap={0.5}>{recent.map(sessionRow)}</VStack>
          </section>
        )}
        {history.status === 'ready' && pinned.length === 0 && projects.length === 0 && recent.length === 0 && (
          <Text type="supporting" color="secondary" className="rail-caption">{searching ? 'No matching sessions' : 'No sessions yet'}</Text>
        )}
      </section>
      <VStack gap={1} className="sidebar-tools" aria-label="Workspace tools">
        <UsageSummary onOpen={selection => onOpenPage('Usage', selection)} />
        <UpdatesButton onOpen={() => onOpenPage('Updates')} />
        <Button label="Configs" size="sm" variant="ghost" onClick={() => onOpenPage('Configs')} />
        <Button label="Settings" size="sm" variant="ghost" onClick={() => onOpenPage('Settings')} />
      </VStack>
    </VStack>
  );
});
