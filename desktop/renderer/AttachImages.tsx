import {useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {FileInput} from '@astryxdesign/core/FileInput';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {MAX_PROMPT_FILES, MAX_PROMPT_FILE_BYTES} from '../shared/promptFiles';
import {PlusIcon} from './SidebarIcons';

export function AttachFiles({isNonlocal = false, insert, mention}: {
  isNonlocal?: boolean;
  insert: (files: File[]) => Promise<string | undefined>;
  mention?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<File[]>([]);
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  async function submit() {
    if (!files.length || isNonlocal || busy) return;
    setBusy(true);
    try {
      const warning = await insert(files);
      if (warning) setError(warning);
      else setOpen(false);
    } finally {
      setBusy(false);
    }
  }

  return <>
    <Button label="Attach files" tooltip="Attach files" size="sm" variant="ghost" isIconOnly
      icon={<Icon icon={PlusIcon} size="sm" />} onClick={() => { setFiles([]); setError(undefined); setOpen(true); }} />
    {open && <Dialog isOpen aria-label="Attach files" onOpenChange={setOpen}>
      <DialogHeader title="Attach files" onOpenChange={setOpen} />
      <VStack gap={3} padding={3}>
        {isNonlocal && (
          <Banner status="warning" role="alert"
            title="File attachments are only supported in local sessions"
            description="Remote sessions cannot access local file references. Switch to a local session to attach files." />
        )}
        {error && <Banner status="error" role="alert" title={error} />}
        {mention && <Button label="@ Mention a project file" size="sm" variant="secondary"
          onClick={() => { setOpen(false); mention(); }} />}
        <FileInput
          label="Files"
          value={files}
          isMultiple
          maxSize={MAX_PROMPT_FILE_BYTES}
          maxFiles={MAX_PROMPT_FILES}
          isDisabled={isNonlocal || busy}
          disabledMessage={isNonlocal ? 'File attachments are only supported in local sessions.' : undefined}
          description="Supports PNG images, .txt and UTF-8 code (including extensionless), .ppt, .pptx, .docx, .xlsx, .pdf, and other local files."
          onChange={value => {
            setError(undefined);
            setFiles(Array.isArray(value) ? value : value ? [value] : []);
          }}
        />
        <Text type="supporting" color="secondary">
          PNG images preview inline. Text and code files are included inline within limits; documents and other binary files (.ppt, .pptx, .docx, .xlsx, .pdf) are staged as local file references that the harness can read using its tools and permissions.
        </Text>
        <HStack gap={2} hAlign="end">
          <Button label="Cancel" variant="secondary" size="sm" onClick={() => setOpen(false)} />
          <Button label="Attach files" variant="primary" size="sm" isLoading={busy}
            isDisabled={isNonlocal || !files.length} onClick={() => void submit()} />
        </HStack>
      </VStack>
    </Dialog>}
  </>;
}
