// Run from desktop with: xvfb-run -a node renderer/interactionPerformance.browser.mjs
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

if (process.versions.electron) {
  const {app, BrowserWindow} = createRequire(import.meta.url)('electron');
  const file = process.argv.at(-1);
  app.setPath('userData', join(dirname(file), 'electron'));
  app.disableHardwareAcceleration();
  void app.whenReady().then(async () => {
    const window = new BrowserWindow({width: 1200, height: 850});
    await window.loadFile(file);
    const run = source => window.webContents.executeJavaScript(source);
    const mouse = (type, x, y) => window.webContents.sendInputEvent({type, x, y, button: 'left', clickCount: 1});
    const separator = '[role=separator]';
    await run(`until(() => $('${separator}') && $('[aria-label="Zoom level"]'))`);

    let [x, y] = await run(`point('${separator}')`);
    const initial = await run(`value('${separator}')`);
    mouse('mouseDown', x, y);
    await run('until(() => pointerId !== 0)');
    assert.equal(await run(`edit(() => {
      pointer('pointermove', '${separator}', ${x + 25}, ${y});
      pointer('pointermove', '${separator}', ${x + 55}, ${y});
      return value('${separator}');
    })`), initial, 'the pointer burst does not change layout before a frame');
    await run(`until(() => Number(value('${separator}')) > Number('${initial}'))`);
    assert.equal(await run('saved.length'), 0, 'previewing a drag does not persist it');
    mouse('mouseUp', x + 95, y);
    await run('until(() => saved.length === 1)');
    const committed = await run(`value('${separator}')`);
    assert.equal(Number(committed), await run(`Math.round(100 * saved[0].root.ratio)`));
    assert.ok(Number(committed) > Number(initial) + 6, 'capture commits the final, off-handle pointer position');

    [x, y] = await run(`point('${separator}')`);
    const lastPress = await run('presses');
    mouse('mouseDown', x, y);
    await run(`until(() => presses > ${lastPress})`);
    await run(`edit(() => {
      pointer('pointermove', '${separator}', ${x - 100}, ${y});
      pointer('pointercancel', '${separator}', ${x - 100}, ${y});
    })`);
    mouse('mouseUp', x - 100, y);
    await run('settle()');
    assert.equal(await run(`value('${separator}')`), committed, 'cancel discards an unpainted preview');
    assert.equal(await run('saved.length'), 1, 'cancel does not persist a ratio');

    await run(`edit(() => key('.jam-graph-viewport', '0'))`);
    assert.equal(await run('zoom()'), '100%');
    const burst = await run(`edit(() => {
      const horizontal = wheel(0, 50);
      const regular = wheel(-48);
      const pinch = wheel(-48, 0, true);
      return [horizontal, regular, pinch, zoom()];
    })`);
    assert.deepEqual(burst, [false, true, true, '100%'], 'only handled wheel and pinch zoom events are consumed');
    await run(`until(() => zoom() === '122%')`);
    await run(`edit(() => key('.jam-graph-viewport', '+'))`);
    assert.equal(await run('zoom()'), '153%', 'keyboard zoom starts from the complete wheel burst');

    const canvas = '.jam-graph-viewport';
    [x, y] = await run(`(() => {
      const rect = $('${canvas}').getBoundingClientRect();
      return [Math.round(rect.right - 20), Math.round(rect.bottom - 60)];
    })()`);
    const origin = await run('cameraX()');
    const beforePan = await run('presses');
    mouse('mouseDown', x, y);
    await run(`until(() => presses > ${beforePan})`);
    assert.deepEqual(await run(`edit(() => {
      pointer('pointermove', '${canvas}', ${x - 20}, ${y});
      pointer('pointermove', '${canvas}', ${x - 30}, ${y});
      return [cameraX(), wheel(-48)];
    })`), [origin, false], 'a pending pan waits for a frame and does not hijack wheel events');
    await run(`until(() => Math.abs(cameraX() - (${origin} - 30)) < .1)`);
    mouse('mouseUp', x - 65, y);
    await run(`until(() => Math.abs(cameraX() - (${origin} - 65)) < .1)`);

    const node = '[data-node-id=first]';
    await run(`edit(() => key('.jam-graph-viewport', '0'))`);
    [x, y] = await run(`point('${node}')`);
    const beforeNodePress = await run('presses');
    mouse('mouseDown', x, y);
    await run(`until(() => presses > ${beforeNodePress})`);
    await run(`edit(() => pointer('pointermove', '${node}', ${x + 5}, ${y + 6}))`);
    mouse('mouseUp', x + 60, y + 24);
    await run('until(() => actions.length === 1)');
    const position = await run('actions[0].position');
    const expected = await run('expectedPlacement(60, 24)');
    assert.ok(position.every((value, i) => Math.abs(value - expected[i]) < 1e-6), 'node placement uses pointerup, not the last frame');
    assert.equal(await run(`$('${node}').getAttribute('aria-pressed')`), 'false', 'a drag does not select the node');

    await run(`edit(() => { key('.jam-graph-viewport', '+'); })`);
    await run(`edit(() => tab('Notes').click())`);
    await run(`until(() => $('[aria-label="Project notes"] textarea'))`);
    await run(`edit(() => type('[aria-label="Project notes"] textarea', 'unsaved notes'))`);
    await run(`edit(() => tab('Jam Graph').click())`);
    assert.equal(await run('zoom()'), '125%', 'a previously visible conditional tile keeps its camera');
    const view = label => run(`edit(() => [...document.querySelectorAll('.jam-graph-views button')]
      .find(button => button.textContent.trim() === '${label}').click())`);
    const visibleNodes = () => run(`Array.from(document.querySelectorAll('.jam-graph-stage .jam-graph-node-name'), el => el.textContent)`);
    const current = ['first', 'second', 'first@3', 'second@2'];
    assert.deepEqual(await visibleNodes(), current, 'keep current nodes, live visits and failures on the canvas');
    await view('Show 2 completed visits');
    await run(`edit(() => $('[data-node-id="first@2"]').click())`);
    assert.equal(await run(`$('.jam-graph-details h3').textContent`), 'first@2');
    await view('Outline');
    assert.deepEqual(await visibleNodes(), [...current, 'first@2', 'retired']);
    await view('Hide completed visits');
    assert.deepEqual(await visibleNodes(), current);
    assert.equal(await run(`$('.jam-graph-details') === null`), true, 'close the inspector for a hidden visit');
    await view('Canvas');
    assert.deepEqual(await visibleNodes(), current);
    assert.equal(await run('actions.length'), 1, 'view changes do not edit the saved graph layout');
    await run(`edit(() => tab('Notes').click())`);
    await run('settle()');
    assert.equal(await run(`$('[aria-label="Project notes"] textarea').value`), 'unsaved notes', 'tab changes cannot reload over an unsaved note');

    const reveal = await run(`(() => {
      const output = Array.from({length: 20}, (_, n) => 'line ' + n).join('\\n');
      showPreview(output);
      const partial = $('[aria-label="Tool output"]').textContent;
      document.documentElement.dataset.omguiReduceMotion = 'true';
      return {partial, output};
    })()`);
    assert.notEqual(reveal.partial, reveal.output, 'the live preview starts with an animated prefix');
    await run('settle()');
    assert.equal(await run(`$('[aria-label="Tool output"]').textContent`), reveal.output, 'turning on reduced motion flushes the rest of the preview');
    assert.ok(await run('atEnd()'), 'newly revealed lines scroll into view while following');
    await run(`$('.transcript-activity-preview').scrollTop = 0; settle()`);
    await run(`showPreview(${JSON.stringify(reveal.output + '\nlast line')}); settle()`);
    assert.equal(await run(`$('.transcript-activity-preview').scrollTop`), 0, 'growth does not override a user scrolling back');
    await run(`showPreview('first\\nsecond\\n  \\n'); settle()`);
    const contrast = await run(`Array.from($('.transcript-activity-preview').querySelectorAll('code'))
      .filter(line => line.textContent.trim()).map(line => Number(getComputedStyle(line).opacity))`);
    assert.equal(contrast.pop(), 1, 'the last nonblank line stays at full contrast');
    assert.ok(contrast.length === 2 && contrast.every(alpha => alpha >= 0.5 && alpha <= 0.7),
      'earlier command and output lines remain readable but noticeably dimmer');
    for (const kind of ['edit', 'write']) {
      await run(`showFile('${kind}', ${JSON.stringify(reveal.output)}); settle()`);
      assert.ok(await run('atEnd()'), `${kind} follows new file content`);
      assert.ok(await run(`(() => {
        const rows = Array.from(call(0).querySelectorAll('code')).filter(row => row.textContent.trim());
        return getComputedStyle(rows.at(-1)).opacity === '1' && getComputedStyle(rows.at(-2)).opacity < 1;
      })()`), `${kind} emphasizes only the last line`);
    }

    await run(`document.documentElement.dataset.omguiReduceMotion = 'false'; showCalls(0, 'running'); settle()`);
    const frames = await run(`(() => {
      const status = $('#preview .transcript-activity-status');
      const [animation] = status.getAnimations({subtree: true});
      animation.pause();
      return [0.15, 0.5, 0.85].map(phase => {
        animation.currentTime = phase * animation.effect.getTiming().duration;
        return [getComputedStyle(status, '::after').clipPath, status.getBoundingClientRect().width];
      });
    })()`);
    assert.equal(new Set(frames.map(([clip]) => clip)).size, 3, 'a silent call cycles through three dot counts');
    assert.equal(new Set(frames.map(([, width]) => width)).size, 1, 'the status keeps its width across frames');
    for (const status of ['pending', 'awaiting-approval', 'denied', 'cancelled', 'error', 'done']) {
      await run(`showCalls(0, '${status}'); settle()`);
      assert.equal(await run(`$('#preview').getAnimations({subtree: true}).some(a => a instanceof CSSAnimation)`),
        false, `${status} calls do not signal execution`);
    }
    await run(`document.documentElement.dataset.omguiReduceMotion = 'true'`);
    await run(`showCalls(20); settle()`);
    assert.ok(await run('atEnd(call(0)) && atEnd(call(1))'), 'search and read output open at the live tail');
    assert.equal(await run('call(0).textContent'), reveal.output + '\n',
      'one expansion includes the full available output');
    assert.equal(await run(`(() => {
      const prefix = call(0).querySelector('pre').firstElementChild;
      const opacity = Number(getComputedStyle(prefix).opacity);
      return opacity >= 0.5 && opacity <= 0.7 && prefix.textContent;
    })()`), reveal.output.slice(0, reveal.output.lastIndexOf('\n') + 1), 'the final newline does not mute the latest result');
    await run(`call(0).scrollTop = 0; settle()`);
    await run(`showCalls(30); settle()`);
    assert.ok(await run('call(0).scrollTop === 0 && atEnd(call(1))'), 'each disclosure follows independently');
    await run(`call(0).scrollTop = call(0).scrollHeight; settle()`);
    await run(`showCalls(35); settle()`);
    assert.ok(await run('atEnd(call(0))'), 'returning to the bottom resumes following');
    await run(`call(0).scrollTop = 0; settle()`);
    await run(`showCalls(40, 'done'); settle()`);
    assert.ok(await run('call(0).scrollTop === 0 && atEnd(call(1))'), 'completion respects both reading positions');
    if (process.env.OMGUI_SCREENSHOT) {
      await run(`call(1).scrollIntoView({block: 'end'}); settle()`);
      await writeFile(process.env.OMGUI_SCREENSHOT, (await window.webContents.capturePage()).toPNG());
    }
    await run(`document.querySelectorAll('.transcript-activity-trigger')[1].click(); settle()`);
    assert.equal(await run(`document.querySelectorAll('#preview .transcript-activity-preview').length`), 1,
      'collapsing a call leaves only its sibling viewport');
    await run(`document.querySelectorAll('.transcript-activity-trigger')[1].click(); settle()`);
    assert.equal(await run('call(1).scrollTop'), 0, 'reopening a completed call starts at the top');
    await run(`showText('\\x1b[31mfirst\\nlast\\x1b[0m'); settle()`);
    assert.ok(await run(`(() => {
      const el = call(0), pre = el.querySelector('pre');
      const first = pre.firstElementChild.firstElementChild, last = pre.lastElementChild;
      return el.clientHeight === el.scrollHeight && pre.textContent === 'first\\nlast'
        && getComputedStyle(first).color === getComputedStyle(last).color
        && getComputedStyle(last).color !== getComputedStyle(pre).color;
    })()`), 'short output fits and preserves ANSI color across the contrast change');
    await run(`showText('x'.repeat(5000)); settle()`);
    assert.ok(await run(`call(0).scrollWidth === call(0).clientWidth && call(0).scrollHeight > call(0).clientHeight
      && call(0).textContent === 'x'.repeat(5000)`), 'long unbroken results wrap without a second disclosure');

    await run(`showMessages('irc', 'irc'); settle()`);
    assert.deepEqual(await run('visibleIrc()'), ['Message 2'], 'only the latest IRC body is visible in loaded history');
    await run(`showMessages('irc', 'irc', 'irc'); settle()`);
    assert.deepEqual(await run('visibleIrc()'), ['Message 3'], 'a new IRC message folds its predecessor');
    await run(`showMessages('irc', 'irc', 'irc', 'assistant'); settle()`);
    assert.deepEqual(await run('visibleIrc()'), [], 'an assistant response folds the last IRC message');
    await run(`$('.transcript-irc button').click(); settle()`);
    assert.deepEqual(await run('visibleIrc()'), ['Message 1'], 'older messages can be opened individually');
    await run(`$('.transcript-irc button').click(); settle()`);
    assert.deepEqual(await run('visibleIrc()'), []);
    await run(`showMessages('jam', 'irc', 'jam'); settle()`);
    assert.deepEqual(await run('visibleIrc()'), ['Message 3'], 'Jam pings fold like IRC messages');
    await run(`showMessages('jam', 'irc', 'jam', 'user'); settle()`);
    assert.deepEqual(await run('visibleIrc()'), [], 'a newer message folds the last Jam ping');

    await run(`showComposer('ultrathink ' + 'a line of text\\n'.repeat(24)); settle()`);
    const sizes = await run(`(() => {
      const input = $('.composer-input'), mirror = $('.composer-keyword-mirror');
      input.scrollTop = 56;
      return [input.clientWidth, mirror.clientWidth, input.clientHeight, mirror.clientHeight];
    })()`);
    assert.equal(sizes[0], sizes[1], 'the mirror excludes the native scrollbar');
    assert.equal(sizes[2], sizes[3], 'the mirror matches a height-limited textarea');
    await run('settle()');
    const offsets = await run(`[$('.composer-input').scrollTop, $('.composer-keyword-mirror').scrollTop]`);
    assert.ok(offsets[0] > 0);
    assert.equal(offsets[0], offsets[1], 'highlighted text follows native textarea scrolling');
    app.quit();
  }).catch(error => {
    console.error(error);
    app.exit(1);
  });
} else {
  const {build} = await import('esbuild');
  const {default: electron} = await import('electron');
  const directory = await mkdtemp(join(tmpdir(), 'omgui-render-interactions-'));
  try {
    const workingDir = fileURLToPath(new URL('../', import.meta.url));
    const file = join(directory, 'fixture.html');
    await build({
      absWorkingDir: workingDir, bundle: true, platform: 'browser', target: 'es2022', jsx: 'automatic',
      define: {'process.env.NODE_ENV': '"production"'}, loader: {'.woff2': 'file'}, outfile: join(directory, 'fixture.js'),
      stdin: {resolveDir: workingDir, loader: 'tsx', contents: `
        import '@astryxdesign/core/reset.css';
        import '@astryxdesign/core/astryx.css';
        import '@astryxdesign/theme-neutral/theme.css';
        import {createRoot} from 'react-dom/client';
        import {flushSync} from 'react-dom';
        import {TileWorkbench} from './renderer/tiling/TileWorkbench';
        import {defaultLayout} from './renderer/tiling/model';
        import {JamGraph} from './renderer/JamGraph';
        import {COLUMN_PITCH, ROW_PITCH, layoutJamGraph} from './renderer/jamGraphLayout';
        import {NotesPanel} from './renderer/NotesPanel';
        import {ToolPreview} from './renderer/ToolPreview';
        import {MessageContent} from './renderer/ConversationContent';
        import {isLatestNotice} from './renderer/transcriptModel';
        import {ComposerTextarea} from './renderer/ComposerTextarea';
        import './renderer/workspace.css';

        const $ = window.$ = selector => document.querySelector(selector);
        const edit = window.edit = update => flushSync(update);
        const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
        window.settle = async () => { await frame(); await frame(); await frame(); };
        window.until = async condition => {
          for (let n = 0; n < 45; n++) {
            if (condition()) return;
            await frame();
          }
          throw Error('Condition not reached: ' + condition);
        };
        window.point = selector => {
          const rect = $(selector).getBoundingClientRect();
          return [Math.round(rect.x + rect.width / 2), Math.round(rect.y + rect.height / 2)];
        };
        window.presses = 0;
        window.pointerId = 0;
        addEventListener('pointerdown', event => { window.presses++; window.pointerId = event.pointerId; }, true);
        window.pointer = (type, selector, clientX, clientY) => $(selector).dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId, clientX, clientY, pointerType: 'mouse', isPrimary: true,
        }));
        window.value = selector => $(selector).getAttribute('aria-valuenow');
        window.zoom = () => $('[aria-label="Zoom level"]').textContent;
        window.cameraX = () => new DOMMatrix(getComputedStyle($('.jam-graph-scene')).transform).m41;
        window.wheel = (deltaY, deltaX = 0, ctrlKey = false) => {
          const selector = '.jam-graph-viewport';
          const [clientX, clientY] = point(selector);
          return !$(selector).dispatchEvent(new WheelEvent('wheel', {bubbles: true, cancelable: true, deltaY, deltaX, ctrlKey, clientX, clientY}));
        };
        window.key = (selector, key) => $(selector).dispatchEvent(new KeyboardEvent('keydown', {key, bubbles: true, cancelable: true}));
        window.tab = label => [...document.querySelectorAll('[role=tab]')].find(button => button.textContent.trim() === label);
        window.type = (selector, value) => {
          const input = $(selector);
          Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(input, value);
          input.dispatchEvent(new Event('input', {bubbles: true}));
        };

        const saved = window.saved = [];
        const actions = window.actions = [];
        window.omgui = {
          async loadLayout() {
            const layout = defaultLayout();
            layout.root.ratio = .68;
            layout.root.first.tabs = ['jam.graph', 'notes'];
            layout.root.first.active = 'jam.graph';
            return layout;
          },
          async saveLayout(layout) { saved.push(layout); },
          async listNoteProjects() { return ['project']; },
          async loadProjectNote() { return {text: 'saved notes', shared: false, revision: '1'}; },
        };
        const definition = {kind: 'agent', prompt: 'Review', agent: null, harness: null, description: null};
        const nodes = ['first', 'second'].map(id => ({id, label: id, state: 'done', definition, runtime: null, detail: ''}));
        nodes.push({...nodes[0], id: 'first@3', label: 'first@3', state: 'running'},
          {...nodes[1], id: 'second@2', label: 'second@2', state: 'failed'},
          {...nodes[0], id: 'first@2', label: 'first@2'},
          {...nodes[1], id: 'retired', label: 'retired', definition: null});
        const graph = {id: 'graph', title: 'Graph', state: 'done', outcome: null, openIncidents: 0, detailed: true,
          nodes, edges: [{from: 'first', to: 'second', label: 'after'}], activity: [], positions: {}, incidents: []};
        const origin = layoutJamGraph(nodes, graph.edges).nodes[0];
        window.expectedPlacement = (dx, dy) => [(origin.x + dx) / COLUMN_PITCH, (origin.y + dy) / ROW_PITCH];
        const workspace = createRoot($('#workbench'));
        edit(() => workspace.render(<TileWorkbench compact={false} definitions={[]} unavailable={[]} initialSessionReady
          workspaceDialogOpen={false} workspacePage={{current: null}} runWorkspaceCommand={command => actions.push(command)}
          author={{status: 'ready', open() {}, retry() {}}} renderUserTile={() => null}
          renderTile={(tile, visible) => tile === 'jam.graph' ? visible.has(tile) && <JamGraph run={graph} act={async action => { actions.push(action); }} />
            : tile === 'notes' ? <NotesPanel project="project" /> : null} />));
        const preview = createRoot($('#preview'));
        document.documentElement.dataset.omguiReduceMotion = 'false';
        window.showPreview = output => edit(() => preview.render(<ToolPreview kind="command" input="command" output={output} live animateInitially />));
        window.showFile = (kind, input) => edit(() => preview.render(
          <ToolPreview key={kind} kind={kind} path="result.ts" input={input} output="" live animateInitially />));
        window.showText = output => edit(() => preview.render(
          <ToolPreview kind="text" output={output} live={false} animateInitially={false} />));
        window.call = index => document.querySelectorAll('#preview .transcript-activity-preview')[index];
        window.showMessages = (...roles) => {
          const messages = roles.map((role, index) => ({role, text: 'Message ' + (index + 1)}));
          edit(() => preview.render(messages.map((message, index) =>
            <MessageContent key={message.text} {...message} autoExpandPreview={isLatestNotice(messages, index)} />)));
        };
        window.visibleIrc = () => Array.from(document.querySelectorAll('.transcript-irc [data-transcript-message]'))
          .filter(body => body.checkVisibility()).map(body => body.textContent);
        window.showCalls = (count, status = 'streaming') => {
          const text = Array.from({length: count}, (_, i) => 'line ' + i + '\\n').join('');
          edit(() => preview.render(['search', 'file'].map(kind => <MessageContent key={kind} role="tool"
            text={text} activity={{kind, label: kind, status, durationMs: null}} working={status !== 'done'} autoExpandPreview />)));
        };
        window.atEnd = (el = window.call(0)) => {
          return el.scrollHeight > el.clientHeight && Math.abs(el.scrollTop + el.clientHeight - el.scrollHeight) <= 1;
        };
        const composer = createRoot($('#composer'));
        const ref = {current: null};
        window.showComposer = value => edit(() => composer.render(<ComposerTextarea ref={ref} className="composer-input" value={value} readOnly />));
      `},
    });
    await writeFile(file, `<!doctype html><html lang="en" data-astryx-theme="neutral"><head><meta charset="utf-8">
      <link rel="stylesheet" href="fixture.css"><script defer src="fixture.js"></script></head><body>
      <section id="workbench" style="height: 460px"></section><section id="preview"></section><section id="composer"></section></body></html>`);
    const result = spawnSync(electron, ['--disable-background-networking', fileURLToPath(import.meta.url), file], {stdio: 'inherit', timeout: 15000});
    if (result.error) throw result.error;
    process.exitCode = result.status ?? 1;
  } finally {
    await rm(directory, {recursive: true, force: true});
  }
}
