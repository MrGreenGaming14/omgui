import {createContext, memo, useCallback, useContext, useEffect, useId, useRef, useState, type ReactNode, type SVGProps} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Divider} from '@astryxdesign/core/Divider';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import type {SessionRow} from '../shared/api';
import {sessionTitle, type HistoryState, type SessionSections} from './history';
import {formatRelativeTime} from './sessionsScreenModel';
import {MobileHost} from './MobileNav';
import {NotesPanel} from './NotesPanel';
import {ProjectActionDialog, type ProjectAction} from './ProjectActionDialog';
import {SessionActionDialog, type SessionAction} from './SessionActionDialog';
import {UsageSummary} from './Usage';
import type {UsageSelection} from './usageModel';
import {UpdatesButton} from './Updates';

// Lucide glyphs (ISC).
function ConfigsIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" {...props}>
    <path d="M21 4h-7m-4 0H3m18 8h-9m-4 0H3m18 8h-5m-4 0H3M14 2v4m-6 4v4m8 4v4" />
  </svg>;
}

function SettingsIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" {...props}>
    <path d="M20 7h-9m3 10H5" />
    <circle cx="17" cy="17" r="3" />
    <circle cx="7" cy="7" r="3" />
  </svg>;
}

export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings' | 'Accounts';

interface SidebarProps {
  history: HistoryState;
  sections: SessionSections;
  search: string;
  searching: boolean;
  onSearch: (query: string) => void;
  onSetProjectExpanded: (project: string, open: boolean) => void;
  hasDelegated: boolean;
  showDelegated: boolean;
  onShowDelegated: (show: boolean) => void;
  pins: ReadonlySet<string> | null;
  pinError: string | null;
  onPin: (id: string, pinned: boolean) => Promise<void>;
  projectPins: ReadonlySet<string> | null;
  onPinProject: (project: string, pinned: boolean) => Promise<void>;
  projectListError: boolean;
  onRetryProjects: () => void;
  onNewInProject: (project: string) => void;
  onSessionChanged: (kind: SessionAction['kind'], id: string) => void;
  onProjectChanged: (project: string, renamedTo?: string) => void;
  onRetryPins: () => void;
  selection: string | null;
  newSessionIcon: ReactNode;
  onSelect: (id: string | null) => void;
  onRetry: () => void;
  onOpenPage: (page: SidebarPage, selection?: UsageSelection) => void;
  onClose?: () => void;
  mobile?: {waiting: number; onInbox: () => void};
  searchFocusRequest?: number;
}

import {FolderIcon} from './SidebarIcons';

function RenameIcon(props: SVGProps<SVGSVGElement>) {
  return <svg data-omgui-icon="pencil" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <path d="M21.17 8.83a2.83 2.83 0 0 0-4-4L5 17l-1 5 5-1Z" /><path d="m15 7 4 4" />
  </svg>;
}

function NotesIcon(props: SVGProps<SVGSVGElement>) {
  return <svg data-omgui-icon="notebook-pen" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" />
    <path d="M14 2v6h6M10 9H8m8 4H8m8 4H8" />
  </svg>;
}

function PinIcon(props: SVGProps<SVGSVGElement>) {
  return <svg data-omgui-icon="pin" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <path d="M12 17v5m-6-5v-1.7c0-1 .5-1.9 1.3-2.4L9 12V5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v7l1.7.9c.8.5 1.3 1.4 1.3 2.4V17Z" />
  </svg>;
}

function DoneIcon(props: SVGProps<SVGSVGElement>) {
  return <svg data-omgui-icon="circle-check" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <circle cx="12" cy="12" r="9" /><path d="m8 12 2.5 2.5L16 9" />
  </svg>;
}

type RowStatus = 'Needs you' | 'Running' | 'Done' | 'Pinned';
function StatusIndicator({status}: {status: RowStatus}) {
  return <HStack className="sidebar-row-status" vAlign="center">
    {status === 'Needs you' ? <Icon icon="warning" color="warning" size="xsm" label={status} />
      : status === 'Running' ? <Spinner size="sm" aria-label={status} />
      : status === 'Done' ? <Icon icon={DoneIcon} color="success" size="xsm" label={status} />
      : <Icon icon={PinIcon} color="secondary" size="xsm" label={status} />}
  </HStack>;
}

function RowAction({label, target, icon, onClick, isDisabled}: {
  label: string; target: string; icon: ReactNode; onClick: () => void | Promise<void>; isDisabled?: boolean;
}) {
  return <Button label={`${label}: ${target}`} tooltip={label} variant="ghost" size="sm" isIconOnly
    className="sidebar-row-action" icon={icon} isDisabled={isDisabled} clickAction={onClick} />;
}

type ObserveRow = (row: HTMLElement, update: (visible: boolean) => void) => () => void;

// Dialog focus restoration walks the opener's neighboring controls. Keep every
// session in the tab order, but only mount action toolbars near the viewport.
function createRowObserver(): ObserveRow {
  const rows = new Map<Element, (visible: boolean) => void>();
  let observer: IntersectionObserver | undefined;
  return (row, update) => {
    observer ??= new IntersectionObserver(entries => {
      for (const entry of entries) rows.get(entry.target)?.(entry.isIntersecting);
    }, {root: row.closest('.sidebar-list'), rootMargin: '50% 0%'});
    rows.set(row, update);
    observer.observe(row);
    return () => {
      observer?.unobserve(row);
      rows.delete(row);
    };
  };
}

const SessionClock = createContext(0);

function SessionTimes({enabled, children}: {enabled: boolean; children: ReactNode}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, [enabled]);
  return <SessionClock value={now}>{children}</SessionClock>;
}

function SessionAge({updated}: {updated: number}) {
  const now = useContext(SessionClock);
  return <Text className="session-age" type="supporting" color="secondary" hasTabularNumbers>
    {formatRelativeTime(updated, now).replace(/ ago$/, '')}
  </Text>;
}

function SidebarRow({label, kind, status, active, expanded, isDisabled, onClick, children, actions, observe, updated, shortcut}: {
  label: string;
  kind: 'Session' | 'Project';
  status?: RowStatus;
  active?: boolean;
  expanded?: boolean;
  isDisabled?: boolean;
  onClick: () => void;
  children: ReactNode;
  actions: ReactNode;
  observe: ObserveRow;
  updated?: number;
  shortcut?: ReactNode;
}) {
  const [showActions, setShowActions] = useState(false);
  const [nearby, setNearby] = useState(false);
  const [focused, setFocused] = useState(false);
  const attach = useCallback((row: HTMLElement | null) => {
    if (row) return observe(row, setNearby);
  }, [observe]);
  const actionsId = useId();
  return (
    <HStack ref={attach} className="session-entry" data-active={active ? 'true' : undefined}
      onFocus={() => setFocused(true)}
      onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false); }}
      data-actions-open={showActions ? '' : undefined} gap={0} vAlign="center">
      {/* A status row's tooltip names the row in full. Otherwise the label's Text shows a cut name on
          hover, and Button shows it on keyboard focus, so no row needs its own tab stop or title. */}
      <Button label={label} tooltip={status ? `${label} · ${status}` : undefined} aria-description={status}
        aria-current={kind === 'Session' && active ? 'true' : undefined} aria-expanded={expanded}
        className="session-row" variant="ghost" size="sm" isDisabled={isDisabled} onClick={onClick}>
        {children}
      </Button>
      {(nearby || focused || showActions) && <>
        {!showActions && updated && updated > 0 ? <SessionAge updated={updated} /> : null}
        {!showActions && shortcut}
        <Button label={`${kind} actions: ${label}`} aria-expanded={showActions} aria-controls={actionsId}
          variant="ghost" size="sm" isIconOnly icon={<Icon icon="moreHorizontal" size="sm" />}
          className="sidebar-row-action sidebar-action-toggle" onClick={() => setShowActions(open => !open)} />
        <HStack id={actionsId} gap={0} vAlign="center" className="sidebar-row-actions">
          {actions}
        </HStack>
      </>}
      {status && <StatusIndicator status={status} />}
    </HStack>
  );
}

// History retains unchanged rows. Keep the per-row actions and their callbacks
// inside the memo boundary so selection only updates the old and new rows.
const SessionEntry = memo(function SessionEntry({row, active, pinned, onSelect, onPin, onAction, observe, mobile}: {
  row: SessionRow;
  active: boolean;
  pinned: boolean | undefined;
  onSelect: SidebarProps['onSelect'];
  onPin: SidebarProps['onPin'];
  onAction: (action: SessionAction) => void;
  observe: ObserveRow;
  mobile: boolean;
}) {
  const title = sessionTitle(row);
  const project = pinned ? row.project?.trim() : null;
  const label = project ? `${title} · ${project}` : title;
  const status = row.waiting ? 'Needs you' : row.working ? 'Running' : row.done ? 'Done' : pinned ? 'Pinned' : undefined;
  return (
    <SidebarRow label={label} kind="Session" status={status} active={active} observe={observe} updated={mobile ? row.updated : undefined}
      onClick={() => onSelect(row.id)} actions={<>
        <RowAction label="Move to project" target={title} icon={<Icon icon={FolderIcon} size="xsm" />}
          onClick={() => onAction({kind: 'move', row})} />
        <RowAction label="Rename session" target={title} icon={<Icon icon={RenameIcon} size="xsm" />}
          onClick={() => onAction({kind: 'rename', row})} />
        <RowAction label={pinned ? 'Unpin session' : 'Pin session'} target={title}
          icon={<Icon icon={PinIcon} size="xsm" />} isDisabled={pinned === undefined} onClick={() => onPin(row.id, !pinned)} />
        <RowAction label="Delete session" target={title} icon={<Icon icon="close" size="xsm" />}
          onClick={() => onAction({kind: 'delete', row})} />
      </>}>
      <VStack gap={0} className="row-label">
        <Text maxLines={1} hasTruncateTooltip={!status} weight={active ? 'semibold' : undefined}>{title}</Text>
        {row.delegated && <Text type="supporting" color="secondary">Delegated</Text>}
        {project && <Text type="supporting" color="secondary" maxLines={1} hasTruncateTooltip={!status}>{project}</Text>}
      </VStack>
    </SidebarRow>
  );
});

export const Sidebar = memo(function Sidebar({
  history, sections: {pinned, projects, recent}, search, searching, onSearch, onSetProjectExpanded,
  hasDelegated, showDelegated, onShowDelegated,
  pins, pinError, onPin, onRetryPins, projectPins, onPinProject, projectListError, onRetryProjects,
  onNewInProject, onSessionChanged, onProjectChanged,
  selection, newSessionIcon, onSelect, onRetry, onOpenPage, onClose, searchFocusRequest, mobile,
}: SidebarProps) {
  const [action, setAction] = useState<SessionAction>();
  const [projectAction, setProjectAction] = useState<ProjectAction>();
  const [projectNotes, setProjectNotes] = useState<string>();
  const searchInput = useRef<HTMLInputElement>(null);
  const [observe] = useState(createRowObserver);

  useEffect(() => {
    if (!searchFocusRequest) return;
    let cancelled = false;
    let frame2 = 0;
    const focusSearch = () => {
      if (cancelled) return;
      const input = searchInput.current;
      if (!input) return;
      if (!input.isConnected) {
        frame2 = requestAnimationFrame(() => {
          if (!cancelled && searchInput.current?.isConnected) {
            searchInput.current.focus();
            searchInput.current.select();
          }
        });
        return;
      }
      input.focus();
      input.select();
    };
    const frame1 = requestAnimationFrame(focusSearch);
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame1);
      cancelAnimationFrame(frame2);
    };
  }, [searchFocusRequest]);
  const pinnedProjectStatuses = new Map<string, 'Running' | 'Done'>();
  if (projects.length) for (const row of pinned) {
    const project = row.project?.trim();
    if (!project || row.waiting || (!row.working && !row.done)) continue;
    if (row.working || !pinnedProjectStatuses.has(project)) {
      pinnedProjectStatuses.set(project, row.working ? 'Running' : 'Done');
    }
  }

  function sessionRow(row: SessionRow) {
    return <SessionEntry key={row.id} row={row} active={row.id === selection} pinned={pins?.has(row.id)}
      onSelect={onSelect} onPin={onPin} onAction={setAction} observe={observe} mobile={!!mobile} />;
  }

  return (
    <VStack className="session-sidebar" data-mobile={mobile ? '' : undefined} role="navigation" aria-label="Sessions" gap={2}>
      <VStack gap={2} className="sidebar-top">
        <HStack gap={2} vAlign="center">
          {mobile ? <img src="./icon-192.png" alt="" className="mobile-logo" /> : <i className="local-dot" aria-hidden />}
          <StackItem size="fill">
            {mobile ? <Text weight="semibold" type="large">Oh My GUI</Text> : <VStack gap={0}>
              <Text weight="semibold">{window.omgui.webAccess ? 'This computer' : location.hostname.split('.')[0]}</Text>
              <Text type="supporting" color="secondary">{window.omgui.webAccess ? 'Local workspace' : 'Remote workspace'}</Text>
            </VStack>}
          </StackItem>
          {onClose && <Button label="Close sessions" isIconOnly icon={<Icon icon="close" size="sm" />} variant="ghost" onClick={onClose} />}
        </HStack>
        <Button
          label="New session"
          variant={mobile ? 'primary' : 'ghost'}
          className="new-session"
          icon={newSessionIcon}
          width="100%"
          onClick={() => onSelect(null)}
        />
        <label className="session-search">
          <Icon icon="search" size="sm" color="secondary" aria-hidden />
          <input ref={searchInput} type="search" aria-label="Search sessions" placeholder={mobile ? 'Search sessions' : 'Search'} value={search} onChange={event => onSearch(event.target.value)} />
        </label>
      </VStack>
      <SessionTimes enabled={!!mobile}>
      <section className="sidebar-list" aria-label="Session history">
        {history.status === 'loading' && <Text type="supporting" color="secondary" role="status" className="rail-caption">Loading sessions…</Text>}
        {history.status === 'error' && (
          <VStack gap={1} className="rail-caption">
            <Text type="supporting" role="alert">Could not refresh sessions. {history.detail}</Text>
            <Button label="Retry" size="sm" variant="secondary" onClick={onRetry} />
          </VStack>
        )}
        {pinError && <VStack gap={1} className="rail-caption">
          <Text type="supporting" role="alert">{pinError}</Text>
          {!pins && <Button label="Retry pins" size="sm" onClick={onRetryPins} />}
        </VStack>}
        {projectListError && <VStack gap={1} className="rail-caption">
          <Text type="supporting" role="alert">Could not list projects.</Text>
          <Button label="Retry listing projects" size="sm" onClick={onRetryProjects} />
        </VStack>}
        {hasDelegated && <VStack className="rail-caption">
          <CheckboxInput size="sm" label="Show delegated sessions" value={showDelegated} onChange={onShowDelegated} />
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
              const isPinned = projectPins?.has(project);
              const pinnedStatus = pinnedProjectStatuses.get(project);
              const status = pinnedStatus === 'Running' || rows.some(row => row.working && !row.waiting) ? 'Running'
                : pinnedStatus === 'Done' || rows.some(row => row.done && !row.waiting) ? 'Done'
                : isPinned ? 'Pinned' : undefined;
              return (
                <section key={project} className="project-group" aria-label={project}>
                  <SidebarRow label={project} kind="Project" status={status} active={active && !open} observe={observe}
                    expanded={open} isDisabled={searching} onClick={() => onSetProjectExpanded(project, !open)}
                    shortcut={mobile && <RowAction label="New session in project" target={project} icon={newSessionIcon}
                      onClick={() => onNewInProject(project)} />}
                    actions={<>
                      {!mobile && <RowAction label="New session in project" target={project} icon={newSessionIcon}
                        onClick={() => onNewInProject(project)} />}
                      <RowAction label="Project notes" target={project} icon={<Icon icon={NotesIcon} size="xsm" />}
                        onClick={() => setProjectNotes(project)} />
                      <RowAction label="Rename project" target={project} icon={<Icon icon={RenameIcon} size="xsm" />}
                        onClick={() => setProjectAction({kind: 'rename', project})} />
                      <RowAction label={isPinned ? 'Unpin project' : 'Pin project'} target={project}
                        icon={<Icon icon={PinIcon} size="xsm" />} isDisabled={!projectPins} onClick={() => onPinProject(project, !isPinned)} />
                      <RowAction label="Delete project" target={project} icon={<Icon icon="close" size="xsm" />}
                        onClick={() => setProjectAction({kind: 'delete', project})} />
                    </>}>
                    <HStack gap={1} vAlign="center" className="row-label">
                      <Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" aria-hidden />
                      <Icon icon={FolderIcon} size="sm" color="secondary" aria-hidden />
                      <StackItem size="fill"><Text weight={active ? 'semibold' : undefined} maxLines={1} hasTruncateTooltip={!status}>{project}</Text></StackItem>
                    </HStack>
                  </SidebarRow>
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
      </SessionTimes>
      {action && <SessionActionDialog action={action} onChanged={onSessionChanged} onClose={() => setAction(undefined)} />}
      {projectAction && <ProjectActionDialog action={projectAction} onChanged={onProjectChanged} onClose={() => setProjectAction(undefined)} />}
      {projectNotes && <Dialog aria-label="Project notes" isOpen purpose="required" width="min(90vw, 42rem)"
        onOpenChange={open => { if (!open) setProjectNotes(undefined); }}>
        <DialogHeader title="Project notes" />
        <NotesPanel project={projectNotes} onClose={() => setProjectNotes(undefined)} />
      </Dialog>}
      {mobile ? <VStack as="section" gap={0} className="sidebar-tools" aria-label="Workspace tools">
        <Button label="Inbox" variant="ghost" icon={<Icon icon="checkDouble" />} aria-haspopup="dialog"
          endContent={mobile.waiting ? <Badge label={mobile.waiting} /> : undefined} onClick={mobile.onInbox} />
        <UsageSummary compact onOpen={() => onOpenPage('Usage')} onAccounts={() => onOpenPage('Accounts')} />
        <HStack vAlign="center" hAlign="between" gap={2}>
          <Button label="Settings" isIconOnly variant="ghost" icon={<Icon icon={SettingsIcon} />} onClick={() => onOpenPage('Settings')} />
          <MobileHost />
        </HStack>
      </VStack> : <VStack as="section" gap={0.5} className="sidebar-tools" aria-label="Workspace tools">
        <UsageSummary onOpen={selection => onOpenPage('Usage', selection)} onAccounts={() => onOpenPage('Accounts')} />
        <Divider />
        <UpdatesButton onOpen={() => onOpenPage('Updates')} />
        <Button label="Configs" size="sm" variant="ghost" icon={<Icon icon={ConfigsIcon} color="secondary" />} onClick={() => onOpenPage('Configs')} />
        <Button label="Settings" size="sm" variant="ghost" icon={<Icon icon={SettingsIcon} color="secondary" />} onClick={() => onOpenPage('Settings')} />
      </VStack>}
    </VStack>
  );
});
