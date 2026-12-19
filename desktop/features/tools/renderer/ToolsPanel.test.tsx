import assert from 'node:assert/strict';
import '../../../../tooling/driver/stylesheets.mjs';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ToolPreview} from './ToolPreview';

test('the detached panel does not offer changes before the tools snapshot arrives', async () => {
  const {ToolsPanel} = await import('./ToolsPanel');
  const html = renderToStaticMarkup(<ToolsPanel detached />);
  assert.match(html, /role="status">Loading/);
  assert.doesNotMatch(html, /<button|<input|role="switch"/);
});

test('completed tool output keeps multiline text and escapes HTML', () => {
  const html = renderToStaticMarkup(<ToolPreview kind="text" output={'first\n<img>'} live={false} animateInitially={false} />);
  assert.match(html, /aria-label="Tool output"/);
  assert.match(html, /first.*&lt;img&gt;/s);
  assert.doesNotMatch(html, /<img>/);
});
