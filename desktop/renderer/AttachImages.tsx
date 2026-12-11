import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {FileInput} from '@astryxdesign/core/FileInput';
import {Icon} from '@astryxdesign/core/Icon';
import {VStack} from '@astryxdesign/core/Layout';
import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';
import {PlusIcon} from './SidebarIcons';

export function AttachImages({insert}: {insert: (files: File[]) => void}) {
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<File[]>([]);
  return <>
    <Button label="Attach images" tooltip="Attach PNG images" size="sm" variant="ghost" isIconOnly
      icon={<Icon icon={PlusIcon} size="sm" />} onClick={() => { setFiles([]); setOpen(true); }} />
    {open && <Dialog isOpen aria-label="Attach images" onOpenChange={setOpen}>
      <DialogHeader title="Attach images" onOpenChange={setOpen} />
      <VStack gap={3} padding={3}>
        <FileInput label="PNG images" value={files} isMultiple accept="image/png" maxSize={MAX_PROMPT_IMAGE_BYTES}
          maxFiles={MAX_PROMPT_IMAGES} onChange={value => setFiles(Array.isArray(value) ? value : value ? [value] : [])} />
        <Button label="Insert images" isDisabled={!files.length} onClick={() => { setOpen(false); insert(files); }} />
      </VStack>
    </Dialog>}
  </>;
}
