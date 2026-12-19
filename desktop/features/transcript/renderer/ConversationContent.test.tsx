import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {SlotContext, type TranscriptSlots} from '../../../ui/slots/transcript';
import {MessageContent} from './ConversationContent';

test('streaming keeps adjacent previews together in a separate section after settled prose', () => {
  const intro = 'Introduction. '.repeat(80).trim();
  const text = `${intro}\n\n![First](a.png)\n\n![Second](b.png)\n\nEnd\n\nMore\n\n`;
  const html = renderToStaticMarkup(<SlotContext value={{} as TranscriptSlots}>
    <MessageContent role="assistant" sessionId="chat" text={text} streaming />
  </SlotContext>);
  const [, settled, previews] = html.split('role="document"');
  assert.ok(settled.includes(intro));
  assert.doesNotMatch(settled, /Checking image/);
  assert.match(previews, /Checking image: a\.png — First….*Checking image: b\.png — Second…/s);
});
