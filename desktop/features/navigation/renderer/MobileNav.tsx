import {useSlots} from '../../../app/shared/slots';
import {createContext, useContext, useState, type ReactNode, type RefObject} from 'react';
import {BottomSheet} from '@astryxdesign/core/BottomSheet';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {SessionRow} from '../../../app/shared/api';
import {sessionTitle} from '../../sessions/renderer/api';
import type {SidebarPage} from './Sidebar';
import {FolderIcon} from '../../../ui/SidebarIcons';

export const WebConnected = createContext(false);

export function MobileHost({project}: {project?: string}) {
  const connected = useContext(WebConnected);
  const host = location.hostname.replace(/\.([^.]+\.)?ts\.net$/, '');
  return <HStack gap={1} vAlign="center" className="mobile-host">
    <i className="local-dot" data-connected={connected} aria-hidden />
    <Text type="supporting" color="secondary" maxLines={1}>
      {project && `${project} · `}{host}{!connected ? ' · Reconnecting…' : !project && ' · Connected'}
    </Text>
  </HStack>;
}

export interface MobileActions {
  openPage: (page: SidebarPage) => void;
  manageTiles: () => void;
  openCommands: () => void;
  openRules: () => void;
}

export function SheetTitle({title, close}: {title: string; close: () => void}) {
  return <HStack hAlign="between" vAlign="center" gap={2}>
    <Heading level={2} maxLines={1}>{title}</Heading>
    <Button label={`Close ${title}`} variant="ghost" isIconOnly icon={<Icon icon="close" />} onClick={close} />
  </HStack>;
}

export function MobileNav({id, title, actions, openProjects, find, children}: {
  id: string | null;
  title: string;
  actions: MobileActions;
  openProjects: () => void;
  find?: {open: () => void; input: RefObject<HTMLInputElement | null>; trigger: RefObject<HTMLButtonElement | null>};
  children: ReactNode;
}) {
  const [sheet, setSheet] = useState<'actions' | 'find'>();
  const close = () => setSheet(undefined);
  const go = (action: () => void) => () => { close(); action(); };
  return <>
    <Button ref={find?.trigger} label="Session actions" variant="ghost" isIconOnly icon={<Icon icon="moreHorizontal" />}
      aria-haspopup="dialog" aria-expanded={sheet === 'actions'} onClick={() => setSheet('actions')} />
    <BottomSheet label="Session actions" height="hug" isOpen={sheet === 'actions'}
      finalFocusRef={sheet === 'find' ? find?.input : undefined} onOpenChange={open => { if (!open) close(); }}>
      <VStack gap={2}>
        <SheetTitle title={title} close={close} />
        {children}
        <List edge="flush" hasDividers>
          {find && <ListItem label="Find in conversation" startContent={<Icon icon="search" />} onClick={() => {
            setSheet('find');
            find.open();
          }} />}
          <ListItem label="Command palette" startContent={<Icon icon="menu" />} onClick={go(actions.openCommands)} />
          <ListItem label="Rules" startContent={<Icon icon="checkDouble" />} onClick={go(actions.openRules)} />
          {id && <ListItem label="Projects" startContent={<Icon icon={FolderIcon} />} onClick={go(openProjects)} />}
          <ListItem label="Manage tiles" startContent={<Icon icon="wrench" />} onClick={go(actions.manageTiles)} />
          {(['Usage', 'Accounts', 'Updates', 'Configs', 'Settings'] as const).map(page =>
            <ListItem key={page} label={page} endContent={<Icon icon="chevronRight" size="sm" color="secondary" />}
              onClick={go(() => actions.openPage(page))} />)}
        </List>
      </VStack>
    </BottomSheet>
  </>;
}

function BranchIcon(props: React.SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" {...props}>
    <circle cx="6" cy="18" r="3" /><circle cx="18" cy="6" r="3" />
    <path d="M6 15V3m12 6c0 5-4 6-9 8" />
  </svg>;
}

export function MobileChanges({session, project, branch}: {session: string; project: string; branch?: string}) {
  const {DiffPanel} = useSlots();
  const [open, setOpen] = useState(false);
  return <>
    <Button label="Project changes" className="mobile-branch" size="sm" variant="ghost" aria-haspopup="dialog" aria-expanded={open}
      icon={<Icon icon={BranchIcon} size="sm" />} endContent={<Icon icon="chevronDown" size="xsm" />}
      onClick={() => setOpen(true)}>{branch || 'Changes'}</Button>
    {open && <BottomSheet label="Project changes" height="tall" isOpen onOpenChange={setOpen}>
      <SheetTitle title="Project changes" close={() => setOpen(false)} />
      <DiffPanel session={session} project={project} mobile />
    </BottomSheet>}
  </>;
}

export function MobileInbox({inbox, onClose, onSelect}: {
  inbox: readonly SessionRow[];
  onClose: () => void;
  onSelect: (session: string) => void;
}) {
  return <BottomSheet label="Inbox" height="hug" isOpen onOpenChange={onClose}>
    <VStack gap={2}>
      <SheetTitle title="Inbox" close={onClose} />
      {!inbox.length ? <Text color="secondary">No sessions need your attention.</Text>
        : <List aria-label="Sessions needing attention" edge="flush" hasDividers>
          {inbox.map(row => <ListItem key={row.id} label={sessionTitle(row)} description={row.project ?? undefined}
            onClick={() => onSelect(row.id)} />)}
        </List>}
    </VStack>
  </BottomSheet>;
}
