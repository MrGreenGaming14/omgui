import {useState, type ReactNode} from 'react';
import {createPortal} from 'react-dom';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {ProjectFilePreview} from './FilesPanel';

export interface ProjectFileLinkProps {
  session: string;
  path: string[];
  children: ReactNode;
}

export function ProjectFileLink({session, path, children}: ProjectFileLinkProps) {
  const [ownerDocument, setOwnerDocument] = useState<Document | null>(null);
  const onOpenChange = (open: boolean) => { if (!open) setOwnerDocument(null); };
  return <>
    <Link type="inherit" hasUnderline aria-haspopup="dialog" data-transcript-text="" onClick={({currentTarget}) => {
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
