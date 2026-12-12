// Run from desktop (with the native addon installed): xvfb-run -a node renderer/transcriptMarkdown.browser.mjs
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {copyFile, mkdtemp, rm} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const require = createRequire(import.meta.url);
const labels = ['Completed task', 'Outstanding task'];
const diffs = [
  {language: 'diff', added: 'Enable rendering', removed: 'Disable rendering'},
  {language: 'diff-ts', added: 'return "Enabled"', removed: 'return "Disabled"'},
];
const markdown = `- [x] ${labels[0]}\n- [ ] ${labels[1]}\n\n` + diffs.map(({language, added, removed}) => (
  `\`\`\`${language}\n@@ -1,2 +1,2 @@\n-${removed}\n+${added}\n unchanged context\n\`\`\``
)).join('\n\n');

function luminance(rgb) {
  return rgb.reduce((sum, value, index) => {
    const srgb = value / 255;
    return sum + (srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4) * [0.2126, 0.7152, 0.0722][index];
  }, 0);
}
function contrast(ink, background) {
  const [a, b] = [luminance(ink), luminance(background)];
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}
function color(rgb) {
  return `#${Buffer.from(rgb).toString('hex')}`;
}

if (process.versions.electron) {
  const {app, BrowserWindow} = require('electron');
  const file = process.argv.at(-1);
  app.setPath('userData', join(dirname(file), 'user-data'));
  app.disableHardwareAcceleration();
  void app.whenReady().then(async () => {
    const window = new BrowserWindow({width: 820, height: 720, webPreferences: {backgroundThrottling: false}});
    try {
      await window.loadFile(file);
      const {webContents} = window;
      const run = source => webContents.executeJavaScript(source);
      webContents.debugger.attach('1.3');
      const {themeRead} = require('../native/omgui_app.node');
      const failures = [];
      for (const dark of [false, true]) {
        const snapshot = JSON.parse(await themeRead(dirname(file), dark));
        assert.equal(snapshot.variant, dark ? 'dark' : 'light');
        const {tasks, blocks, viewport} = await run(`window.measure(${JSON.stringify(snapshot)})`);
        assert.deepEqual(tasks.map(task => [task.checked, task.readOnly]), [[true, true], [false, true]]);
        const {nodes} = await webContents.debugger.sendCommand('Accessibility.getFullAXTree');
        const checkboxes = nodes.filter(node => node.role?.value === 'checkbox');
        assert.deepEqual(checkboxes.map(node => [node.name.value, node.properties.find(prop => prop.name === 'checked')?.value.value]),
          [[labels[0], 'true'], [labels[1], 'false']]);
        assert.equal(blocks.length, diffs.length);
        const screenshot = await webContents.capturePage();
        const [scaleFactor] = screenshot.getScaleFactors();
        const {width, height} = screenshot.getSize(scaleFactor);
        const pixels = screenshot.toBitmap({scaleFactor});
        assert.equal(pixels.length, width * height * 4);
        const scaleX = width / viewport.width;
        const scaleY = height / viewport.height;
        const pixelAt = (x, y) => {
          assert.ok(x >= 0 && x < width && y >= 0 && y < height, `sample outside the transcript at ${x}, ${y}`);
          const offset = (y * width + x) * 4;
          return [pixels[offset + 2], pixels[offset + 1], pixels[offset]];
        };
        const at = (x, y) => pixelAt(Math.floor(x * scaleX), Math.floor(y * scaleY));
        // Find the rendered pixel closest to the full-coverage ink. This
        // excludes antialiasing fringes and still measures the screen paint.
        const ink = ({x, y, right, bottom}, css) => {
          const target = css.match(/\d+/g).slice(0, 3).map(Number);
          let best = Infinity;
          let pixel;
          for (let row = Math.floor(y * scaleY); row < Math.ceil(bottom * scaleY); row++) {
            for (let column = Math.floor(x * scaleX); column < Math.ceil(right * scaleX); column++) {
              const sample = pixelAt(column, row);
              const distance = sample.reduce((sum, value, index) => sum + (value - target[index]) ** 2, 0);
              if (distance < best) {
                best = distance;
                pixel = sample;
              }
            }
          }
          return pixel;
        };
        const report = (label, foreground, background, minimum) => {
          const ratio = contrast(foreground, background);
          const result = `${snapshot.variant} ${label}: ${color(foreground)} on ${color(background)} = ${ratio.toFixed(2)}:1`;
          console.log(result);
          if (ratio < minimum) failures.push(result);
        };
        for (const [index, {box, mark, markColor, fill, border}] of tasks.entries()) {
          const background = at(Math.floor(box.x) - 2, Math.floor(box.y + box.height / 2));
          const paint = index === 0 ? ink(box, fill) : ink(box, border);
          report(index === 0 ? 'checked fill' : 'unchecked outline', paint, background, 3);
          if (index === 0) report('checked glyph', ink(mark, markColor), paint, 3);
        }
        assert.deepEqual(await run(`Array.from(document.querySelectorAll('[data-transcript-message] input[type=checkbox]'),
          input => { input.click(); return input.checked; })`), [true, false]);
        for (const [index, rows] of blocks.entries()) {
          const {language, added, removed} = diffs[index];
          assert.deepEqual(rows.map(({kind, marker, content}) => [kind, marker, content]),
            [['removed', '-', removed], ['added', '+', added]]);
          const stringTokens = rows.flatMap(row => row.parts.filter(part => part.token));
          assert.deepEqual(stringTokens.map(part => part.text), language === 'diff-ts' ? ['"Disabled"', '"Enabled"'] : []);
          for (const {kind, box, marker, parts, context} of rows) {
            const background = at(Math.floor(box.right) - 4, Math.floor(box.y + box.height / 2));
            assert.notDeepEqual(background, at(Math.floor(context.right) - 4, Math.floor(context.y + context.height / 2)), 'diff row is tinted');
            const weakest = new Map();
            for (const part of parts) {
              const name = part.text === marker ? 'prefix' : part.token ? 'string' : 'text';
              const sample = ink(part.box, part.color);
              const other = weakest.get(name);
              if (!other || contrast(sample, background) < contrast(other, background)) weakest.set(name, sample);
            }
            for (const [name, sample] of weakest) report(`${language} ${kind} ${name}`, sample, background, 4.5);
          }
        }
      }
      assert.equal(failures.length, 0, failures.join('\n'));
    } finally {
      window.destroy();
    }
    app.exit(0);
  }).catch(error => {
    console.error(error);
    app.exit(1);
  });
} else {
  const {build} = await import('esbuild');
  const electron = process.env.ELECTRON_BINARY ?? require('electron');
  const directory = await mkdtemp(join(tmpdir(), 'omgui-transcript-markdown-'));
  try {
    const workingDir = fileURLToPath(new URL('../', import.meta.url));
    const file = join(directory, 'index.html');
    await build({
      absWorkingDir: workingDir, bundle: true, platform: 'browser', target: 'es2022', jsx: 'automatic',
      define: {'process.env.NODE_ENV': '"production"'}, loader: {'.woff2': 'file', '.woff': 'file', '.ttf': 'file'},
      outfile: join(directory, 'index.js'),
      stdin: {resolveDir: workingDir, loader: 'tsx', contents: `
        import {flushSync} from 'react-dom';
        import {createRoot} from 'react-dom/client';
        import '@astryxdesign/core/reset.css';
        import '@astryxdesign/core/astryx.css';
        import '@astryxdesign/theme-neutral/fonts.css';
        import '@astryxdesign/theme-neutral/theme.css';
        import {ChatLayout, ChatMessage, ChatMessageList} from '@astryxdesign/core/Chat';
        import {MessageContent} from './renderer/ConversationContent';
        import {applyTheme} from './renderer/applyTheme';
        import './renderer/workspace.css';
        import './renderer/theme.css';
        const root = createRoot(document.getElementById('root'));
        flushSync(() => root.render(<main className="workspace">
          <ChatLayout className="chat-layout" density="balanced">
            <ChatMessageList align="top" gap={4}>
              <ChatMessage sender="assistant"><MessageContent role="assistant" text={${JSON.stringify(markdown)}} /></ChatMessage>
            </ChatMessageList>
          </ChatLayout>
        </main>));
        const rect = element => element.getBoundingClientRect().toJSON();
        window.measure = async snapshot => {
          applyTheme(snapshot, document.documentElement);
          await document.fonts.ready;
          await new Promise(requestAnimationFrame);
          await Promise.all(document.getAnimations().filter(animation => animation instanceof CSSTransition)
            .map(animation => animation.finished.catch(() => {})));
          const tasks = Array.from(document.querySelectorAll('[data-transcript-message] input[type=checkbox]'), input => {
            const indicator = input.parentElement.querySelector('.astryx-checkbox-indicator');
            const mark = indicator.querySelector('.astryx-checkbox-indicator-check');
            const {backgroundColor: fill, borderTopColor: border} = getComputedStyle(indicator);
            const {checked, readOnly} = input;
            return {checked, readOnly, box: rect(indicator), mark: rect(mark), markColor: getComputedStyle(mark).color, fill, border};
          });
          const blocks = Array.from(document.querySelectorAll('[data-transcript-message] .astryx-code-block code'), block => {
            const context = rect(block.querySelector('[data-line]:not([data-diff])'));
            return Array.from(block.querySelectorAll('[data-diff=removed], [data-diff=added]'), row => {
              const first = row.querySelector('[data-diff-marker]');
              const content = first.nextElementSibling;
              const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
              const parts = [];
              const range = document.createRange();
              while (walker.nextNode()) {
                const node = walker.currentNode;
                if (!node.textContent.trim()) continue;
                range.selectNodeContents(node);
                parts.push({text: node.textContent, token: node.parentElement.classList.contains('astryx-token-string'),
                  color: getComputedStyle(node.parentElement).color, box: rect(range)});
              }
              return {kind: row.dataset.diff, marker: first.textContent, content: content.textContent, box: rect(row), context, parts};
            });
          });
          return {tasks, blocks, viewport: {width: innerWidth, height: innerHeight}};
        };
      `},
    });
    await copyFile(new URL('./index.html', import.meta.url), file);
    const result = spawnSync(electron, ['--disable-background-networking', '--force-device-scale-factor=1', fileURLToPath(import.meta.url), file],
      {stdio: 'inherit', timeout: 15000});
    if (result.error) throw result.error;
    process.exitCode = result.status ?? 1;
  } finally {
    await rm(directory, {recursive: true, force: true});
  }
}
