import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {TerminalOutput} from './TerminalPanel';

test('terminal output strips ANSI controls without interpreting command output as HTML', () => {
  const html = renderToStaticMarkup(<TerminalOutput label="Build log" text={'\x1b[31m<script>\x1b[0m done'} />);
  assert.match(html, /aria-label="Build log"/);
  assert.match(html, /&lt;script&gt;.* done/);
  assert.doesNotMatch(html, /<script>|\x1b/);
});
