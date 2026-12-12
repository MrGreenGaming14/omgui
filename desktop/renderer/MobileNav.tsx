import type {SVGProps} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {List, ListItem} from '@astryxdesign/core/List';
import {Text} from '@astryxdesign/core/Text';
import type {SessionRow} from '../shared/api';
import {sessionTitle} from './history';
import {FolderIcon} from './SidebarIcons';

function SettingsIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" {...props}>
    <path d="M20 7h-9m3 10H5" />
    <circle cx="17" cy="17" r="3" />
    <circle cx="7" cy="7" r="3" />
  </svg>;
}

export function MobileNav({inbox, inboxOpen, onProjects, onChat, onInbox, onSettings, onInboxOpenChange, onSelect}: {
  inbox: readonly SessionRow[];
  inboxOpen: boolean;
  onProjects: () => void;
  onChat: () => void;
  onInbox: () => void;
  onSettings: () => void;
  onInboxOpenChange: (open: boolean) => void;
  onSelect: (session: string) => void;
}) {
  return (
    <>
      <nav className="mobile-nav" aria-label="Workspace">
        <Button className="mobile-nav-item" label="Projects" size="sm" variant="ghost" icon={<Icon icon={FolderIcon} size="sm" />} onClick={onProjects} />
        <Button className="mobile-nav-item" label="Chat" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={onChat} />
        <span className="mobile-nav-inbox">
          <Button className="mobile-nav-item" label="Inbox" size="sm" variant="ghost" icon={<Icon icon="warning" size="sm" />} onClick={onInbox} />
          {inbox.length > 0 && <Badge className="mobile-nav-count" label={inbox.length} variant="neutral" />}
        </span>
        <Button className="mobile-nav-item" label="Settings" size="sm" variant="ghost" icon={<Icon icon={SettingsIcon} size="sm" />} onClick={onSettings} />
      </nav>
      {inboxOpen && <Dialog aria-label="Inbox" isOpen width="min(92dvw, 28rem)" maxHeight="85dvh"
        onOpenChange={onInboxOpenChange}>
        <DialogHeader title="Inbox" hasDivider onOpenChange={onInboxOpenChange} />
        <div className="page-dialog-body">
          {inbox.length === 0
            ? <Text role="status" color="secondary">No sessions need your attention.</Text>
            : <List aria-label="Sessions needing attention" edge="flush" density="compact" hasDividers>
              {inbox.map(row => (
                <ListItem key={row.id} label={sessionTitle(row)} description={row.project ?? undefined}
                  onClick={() => onSelect(row.id)} />
              ))}
            </List>}
        </div>
      </Dialog>}
    </>
  );
}
