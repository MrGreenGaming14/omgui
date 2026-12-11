import {useState, type ReactNode} from 'react';
import {createPortal} from 'react-dom';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {ProjectFilePreview} from './FilesPanel';

export function ProjectFileLink({session, path, children}: {session: string; path: string[]; children: ReactNode}) {
  const [ownerDocument, setOwnerDocument] = useState<Document | null>(null);
  const onOpenChange = (open: boolean) => { if (!open) setOwnerDocument(null); };
  return <>
    <Link type="inherit" hasUnderline aria-haspopup="dialog" data-transcript-text="" onClick={({currentTarget}) => {
      // Dialog restores focus to the control focused when it opens.
      currentTarget.focus({preventScroll: true});
      setOwnerDocument(currentTarget.ownerDocument);
    }}>{children}</Link>
    {ownerDocument && createPortal(
      <Dialog isOpen onOpenChange={onOpenChange} width="min(90vw, 48rem)">
        <VStack gap={3}>
          <DialogHeader title="File preview" onOpenChange={onOpenChange} />
          <ProjectFilePreview session={session} path={path} />
        </VStack>
      </Dialog>, ownerDocument.body)}
  </>;
}
