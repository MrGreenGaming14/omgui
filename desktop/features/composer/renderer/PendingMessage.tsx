import {Button} from '@astryxdesign/core/Button';
import {ChatMessage, ChatMessageBubble} from '@astryxdesign/core/Chat';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import type {Transcript} from '../../../app/shared/api';
import {useSlots} from '../../../app/shared/slots';
import {FileChipIcon} from '../../../ui/FileChipIcon';
import {formatFileSize} from '../shared/promptFiles';
import {activeImages} from './promptDraft';
import {useComposer} from './composerContext';

export function PendingMessage({id, role, text, files}: Transcript['messages'][number]) {
  const {id: session, operation, operations} = useComposer();
  const item = operation?.queued?.get(id);
  const withdrawing = item?.withdrawal !== undefined;
  const draft = item?.draft;
  const {MessageContent, ChatImage} = useSlots();
  const images = draft && activeImages(draft);
  return (
    <ChatMessage sender="user">
      <ChatMessageBubble className="user-bubble queued-bubble">
        <VStack gap={1}>
          <Text type="supporting" weight="semibold" color="secondary">{role === 'sending' ? 'Sending…' : 'Queued · Not sent yet'}</Text>
          {text && <MessageContent role={role} text={text} />}
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" className="sent-images">
            {images.map(({file, number}) => <ChatImage key={number} name={`Image #${number}`} file={file} />)}
          </HStack>}
          {files && files.length > 0 && <HStack gap={1} wrap="wrap" className="sent-files" aria-label="Attached files">
            {files.map((file, index) => (
              <Token key={`${file.name}:${index}`} size="sm" label={file.name}
                icon={<Icon icon={FileChipIcon} size="sm" />}
                endContent={<Text type="supporting" color="secondary">{file.kind} · {formatFileSize(file.bytes)}</Text>} />
            ))}
          </HStack>}
          {session && item && <HStack gap={1} wrap="wrap">
            <Button label="Edit" aria-label="Edit queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => void operations.withdrawQueued(session, id, 'edit')} />
            <Button label="Cancel" aria-label="Cancel queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => void operations.withdrawQueued(session, id, 'cancel')} />
          </HStack>}
        </VStack>
      </ChatMessageBubble>
    </ChatMessage>
  );
}
