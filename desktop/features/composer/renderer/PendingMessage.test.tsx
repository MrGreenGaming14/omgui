import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ContextType} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {SlotContext, type ComposerSlots} from '../../../ui/slots/composer';
import {ComposerContext} from './composerContext';
import {PendingMessage} from './PendingMessage';
import {emptyDraft, pasteImages} from './promptDraft';

test('queued previews show only the image attached to the matching draft', () => {
  const file = new File(['photo'], 'photo.png', {type: 'image/png'});
  const draft = pasteImages(emptyDraft, [file], 0, 0).draft!;
  const queued = new Map([['first', {draft, receipt: 'receipt'}]]);
  type Composer = NonNullable<ContextType<typeof ComposerContext>>;
  const composer: Pick<Composer, 'id' | 'operation'> = {id: 'session', operation: {queued}};
  const slots = {ChatImage: ({name, file}: {name: string; file: File}) => `${name}: ${file.name}`} as ComposerSlots;
  const render = (id: string) => renderToStaticMarkup(<SlotContext value={slots}>
    <ComposerContext value={composer as Composer}><PendingMessage id={id} role="queued" text="" /></ComposerContext>
  </SlotContext>);
  assert.match(render('first'), /Image #1: photo.png/);
  assert.doesNotMatch(render('second'), /photo.png/);
});
