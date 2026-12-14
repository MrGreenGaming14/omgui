// Run with: xvfb-run -a node renderer/applyTheme.browser.mjs
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

if (process.versions.electron) {
  const {app, BrowserWindow} = createRequire(import.meta.url)('electron');
  const doc = process.argv.at(-1);
  app.setPath('userData', join(dirname(doc), 'electron'));
  app.disableHardwareAcceleration();
  void app.whenReady().then(async () => {
    const window = new BrowserWindow({width: 800, height: 750});
    window.webContents.on('render-process-gone', (_event, details) => console.error(details));
    window.webContents.on('console-message', event => {
      if (event.level === 'error' && !event.message.includes('Content Security Policy')) console.error(event.message);
    });
    await window.loadFile(doc);
    const run = source => window.webContents.executeJavaScript(source);
    const composer = JSON.stringify('.astryx-chat-composer > :has(textarea)');
    await run('ready');
    assert.equal(await run(`paint('.updates-count').color`), 'rgb(16, 16, 16)');
    assert.equal(await run(`paint('.updates-count').backgroundColor`), 'rgb(238, 196, 72)');
    assert.equal(await run(`paint('.plain-badge').color`), 'rgb(158, 158, 158)');
    assert.equal(await run(`paint('.tile-tab').backgroundColor`), 'rgb(71, 71, 71)');
    assert.equal(await run(`paint(${composer}).backgroundColor`), 'rgb(33, 43, 53)');
    assert.equal(await run(`paint('.composer-keyword-field').backgroundColor`), 'rgba(0, 0, 0, 0)');
    assert.equal(await run(`paint('.composer-keyword-field').borderTopWidth`), '0px');
    await run(`document.querySelector('.composer-input').focus(); settle()`);
    assert.equal(await run(`paint('.composer-keyword-field').borderTopColor`), 'rgb(202, 113, 52)', 'an explicit focus border still applies to the bare editor');
    assert.equal(await run(`paint('.session-sidebar').backgroundColor`), 'rgb(11, 21, 31)');
    await run('settle()');
    assert.equal(await run(`paint('.astryx-checkbox-indicator').backgroundColor`), 'rgb(40, 119, 119)');
    assert.equal(await run(`paint('.astryx-slider-thumb').backgroundColor`), 'rgb(68, 85, 102)');
    assert.equal(await run(`paint('.astryx-progress-bar-fill').backgroundColor`), 'rgb(208, 100, 127)');
    assert.equal(await run(`paint('.astryx-code-block code', '::highlight(astryx-keyword)').color`), 'rgb(23, 139, 171)');
    assert.equal(await run(`paint('.astryx-chat-message-list').width`), '420px');
    assert.equal(await run(`paint('.composer-mention').color`), 'rgb(24, 105, 187)');
    assert.equal(await run(`paint('.astryx-button').fontSize`), '21px');
    assert.match(await run(`paint('.astryx-button').fontFamily`), /Theme Test Font/);
    assert.equal(await run(`document.fonts.size > 0 && [...document.fonts].some(font => font.family.includes('Theme Test Font'))`), true);
    const spinner = `paint('.astryx-spinner [aria-hidden] + span')`;
    const shimmer = `paint('.composer-working-label')`;
    assert.equal(await run(`${spinner}.animationName`), 'omgui-theme-spin');
    assert.equal(await run(`${spinner}.animationDuration`), '1.3s');
    assert.equal(await run(`${spinner}.animationTimingFunction`), 'linear');
    assert.equal(await run(`${shimmer}.animationName`), 'omgui-theme-shimmer');
    assert.equal(await run(`${shimmer}.animationTimingFunction`), 'linear');
    await run(`motion({'motion.frame': '80'})`);
    assert.match(await run(`${shimmer}.animationTimingFunction`), /^steps\(16[,)]/);
    assert.equal(await run(`${spinner}.animationTimingFunction`), 'linear');
    await run(`motion({'motion.frame': '16', 'motion.spinner.turns': '0'})`);
    assert.equal(await run(`${shimmer}.animationTimingFunction`), 'linear');
    assert.equal(await run(`${spinner}.animationName`), 'none');
    await run(`motion({'motion.frame': 'bogus'})`);
    assert.equal(await run(`${shimmer}.animationTimingFunction`), 'linear');
    assert.equal(await run(`${spinner}.animationName`), 'omgui-theme-spin');
    await run(`document.documentElement.setAttribute('data-omgui-reduce-motion', 'true')`);
    assert.ok(await run(`parseFloat(${spinner}.animationDuration) < 0.01`));
    await run(`document.documentElement.removeAttribute('data-omgui-reduce-motion')`);
    assert.equal(await run(`paint('.workspace', '::before').opacity`), '0.45');
    assert.match(await run(`paint('.workspace', '::before').backgroundImage`), /^url\("data:image\/png;base64,/);
    assert.match(await run(`paint('.workspace').backgroundImage`), /linear-gradient\(37deg/);
    assert.equal(await run(`paint('.tile-viewport').backgroundColor`), 'rgba(0, 0, 0, 0)', 'ground stays visible under its default tile');
    assert.match(await run(`paint('[data-omgui-icon="search"]').maskImage`), /^url\("data:image\/png;base64,/);

    await run(`document.querySelector('.astryx-text-input input').focus()`);
    await run('settle()');
    assert.equal(await run(`paint('.astryx-text-input').borderTopColor`), 'rgb(202, 113, 52)');
    assert.equal(await run(`paint('.astryx-text-input').paddingInlineStart`), '13px');
    await run(`document.querySelector('.astryx-text-input input').blur()`);
    const debuggerApi = window.webContents.debugger;
    debuggerApi.attach();
    await debuggerApi.sendCommand('DOM.enable');
    await debuggerApi.sendCommand('CSS.enable');
    await run(`document.fonts.load('16px "OMGUI Emoji"', '0🙂')`);
    await run('document.fonts.ready');
    const platformFonts = async selector => {
      const {root} = await debuggerApi.sendCommand('DOM.getDocument');
      const {nodeId} = await debuggerApi.sendCommand('DOM.querySelector', {nodeId: root.nodeId, selector});
      return (await debuggerApi.sendCommand('CSS.getPlatformFontsForNode', {nodeId})).fonts;
    };
    const asciiFonts = await platformFonts('.ascii-fallback-probe');
    assert.ok(asciiFonts.length > 0 && asciiFonts.every(font => !/emoji/i.test(font.familyName)),
      'ASCII digits and punctuation must use a text font even when the emoji face is the first fallback');
    const emojiFonts = await platformFonts('.emoji-fallback-probe');
    assert.ok(emojiFonts.some(font => /emoji/i.test(font.familyName)), 'actual emoji must still use the emoji face');
    const keycapFonts = await platformFonts('.keycap-fallback-probe');
    assert.ok(keycapFonts.some(font => /emoji/i.test(font.familyName)), 'keycap emoji must still render as emoji');
    const {root} = await debuggerApi.sendCommand('DOM.getDocument');
    const {nodeId} = await debuggerApi.sendCommand('DOM.querySelector', {nodeId: root.nodeId, selector: '.tile-tab'});
    await debuggerApi.sendCommand('CSS.forcePseudoState', {nodeId, forcedPseudoClasses: ['hover']});
    assert.equal(await run(`paint('.tile-tab').backgroundColor`), 'rgb(71, 71, 71)', 'selected fill wins over inherited hover');
    assert.equal(await run(`paint('.tile-tab').borderTopColor`), 'rgb(197, 185, 48)', 'unrelated hover border survives selection');
    await debuggerApi.sendCommand('CSS.forcePseudoState', {nodeId, forcedPseudoClasses: ['hover', 'active']});
    assert.equal(await run(`paint('.tile-tab').backgroundColor`), 'rgb(78, 98, 12)', 'pressed fill wins over selection');
    await debuggerApi.sendCommand('CSS.forcePseudoState', {nodeId, forcedPseudoClasses: ['hover', 'active', 'focus-visible']});
    assert.equal(await run(`paint('.tile-tab').borderTopColor`), 'rgb(18, 52, 86)', 'focus survives the simultaneous selected press');
    assert.equal(await run(`paint('.tile-tab').backgroundColor`), 'rgb(78, 98, 12)');
    await run(`document.querySelector('.tile-tab').setAttribute('aria-disabled', 'true')`);
    assert.equal(await run(`paint('.tile-tab').color`), 'rgb(153, 153, 153)', 'disabled suppresses pressed, hover and focus');
    assert.equal(await run(`paint('.tile-tab').backgroundColor`), 'rgb(71, 71, 71)', 'disabled preserves selection');
    await run('glass(false); settle()');
    assert.match(await run(`paint(${composer}).backdropFilter`), /blur/);
    assert.match(await run(`paint('.workspace').backgroundImage`), /radial-gradient/);
    assert.equal(await run(`paint('.astryx-code-block').backdropFilter`), 'none');
    const transparency = async value => {
      await debuggerApi.sendCommand('Emulation.setEmulatedMedia', {features: [{name: 'prefers-reduced-transparency', value}]});
      await run('settle()');
    };
    await transparency('reduce');
    assert.equal(await run(`paint('.workspace').backgroundImage`), 'none');
    assert.equal(await run(`paint('.tile-viewport').backgroundColor`), 'rgb(16, 16, 16)');
    assert.equal(await run(`paint(${composer}).backgroundColor`), 'rgb(33, 43, 53)');
    assert.equal(await run(`paint(${composer}).backdropFilter`), 'none');
    await transparency('no-preference');
    assert.match(await run(`paint(${composer}).backdropFilter`), /blur/);
    await run('glass(true); settle()');
    assert.equal(await run(`paint(${composer}).backdropFilter`), 'none');
    assert.equal(await run(`paint('.workspace').backgroundImage`), 'none');
    debuggerApi.detach();
    await run(`document.documentElement.style.setProperty('--omgui-chat-width', '300px')`);
    assert.equal(await run(`paint('.astryx-chat-message-list').width`), '300px', 'explicit profile width wins over theme default');

    await run('rejectGround()');
    assert.equal(await run(`document.documentElement.hasAttribute('data-omgui-ground')`), false);
    assert.equal(await run(`paint('.tile-viewport').backgroundColor`), 'rgb(16, 16, 16)', 'invalid image does not leave a transparent tile');
    await run('update()');
    assert.equal(await run(`paint('.updates-count').color`), 'rgb(255, 255, 255)');
    assert.equal(await run(`paint('.updates-count').backgroundColor`), 'rgb(131, 103, 0)');
    assert.equal(await run(`paint('.plain-badge').color`), 'rgb(106, 106, 106)');
    assert.equal(await run(`paint(${composer}).backgroundColor`), 'rgb(86, 52, 18)');
    assert.equal(await run(`getComputedStyle(document.documentElement).colorScheme`), 'light');
    assert.equal(await run(`paint('.workspace', '::before').backgroundImage`), 'none');
    assert.equal(await run(`paint('[data-omgui-icon="search"]').maskImage`), 'none');
    assert.equal(await run(`paint('.tile-viewport').backgroundColor`), 'rgb(16, 16, 16)', 'plain restores solid ground');
    assert.equal(await run(`document.adoptedStyleSheets.some(sheet => [...sheet.cssRules].some(rule => rule.cssText.includes('invalid.test')))`), false);
    assert.equal(await run(`[...document.fonts].some(font => font.family.includes('Theme Test Font'))`), false);
    await run('restore()');
    await run('settle()');
    assert.equal(await run(`document.documentElement.dataset.theme`), 'dark');
    assert.equal(await run(`paint(${composer}).backgroundColor === 'rgb(86, 52, 18)'`), false);
    console.log('Astryx/desktop computed theme paints, state composition, assets and restoration passed');
    app.quit();
  }).catch(error => {
    console.error(error);
    app.exit(1);
  });
} else {
  const {build} = await import('esbuild');
  const {default: executable} = await import('electron');
  const dir = await mkdtemp(join(tmpdir(), 'omgui-theme-paint-'));
  try {
    const workingDir = fileURLToPath(new URL('../', import.meta.url));
    const font = await readFile(new URL('../node_modules/@astryxdesign/theme-neutral/fonts/figtree-latin-400-normal.woff2', import.meta.url));
    const png = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j014AAAAASUVORK5CYII=';
    await build({
      absWorkingDir: workingDir, bundle: true, target: 'es2022', platform: 'browser', jsx: 'automatic',
      loader: {'.woff2': 'file'},
      define: {'process.env.NODE_ENV': '"production"'}, outfile: join(dir, 'fixture.js'),
      stdin: {resolveDir: workingDir, loader: 'tsx', contents: `
        import '@astryxdesign/core/reset.css';
        import '@astryxdesign/core/astryx.css';
        import '@astryxdesign/theme-neutral/theme.css';
        import {createRoot} from 'react-dom/client';
        import {flushSync} from 'react-dom';
        import {Badge} from '@astryxdesign/core/Badge';
        import {Button} from '@astryxdesign/core/Button';
        import {ChatComposer, ChatMessageList} from '@astryxdesign/core/Chat';
        import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
        import {CodeBlock} from '@astryxdesign/core/CodeBlock';
        import {Icon} from '@astryxdesign/core/Icon';
        import {ProgressBar} from '@astryxdesign/core/ProgressBar';
        import {Slider} from '@astryxdesign/core/Slider';
        import {Spinner} from '@astryxdesign/core/Spinner';
        import {TextInput} from '@astryxdesign/core/TextInput';
        import {applyTheme} from './renderer/applyTheme';
        import {ComposerStatus} from './renderer/ComposerStatus';
        import {ComposerTextarea} from './renderer/ComposerTextarea';
        import './renderer/workspace.css';
        import './renderer/preferences.css';
        import './renderer/tiling/tiling.css';
        import './renderer/theme.css';
        const root = document.documentElement;
        const fixture = createRoot(document.querySelector('#root'));
        flushSync(() => fixture.render(<main className="workspace" style={{display: 'block'}}>
          <header className="tile-bar"><button className="tile-tab" aria-selected="true">Chat</button></header>
          <aside className="session-sidebar">Sessions</aside>
          <section className="tile-viewport">
            <ChatComposer input={<ComposerTextarea ref={{current: null}} aria-label="Prompt"
              value={'Check @"a path/ultrathink" for me'} className="composer-input" readOnly />} />
          </section>
          <section className="chat-layout"><ChatMessageList>Message</ChatMessageList></section>
          <ComposerStatus phase="working" canInterrupt={false} />
          <code className="ascii-fallback-probe" style={{fontFamily: "'OMGUI Emoji', monospace"}}>c0f180de #* 123</code>
          <span className="emoji-fallback-probe" style={{fontFamily: "'OMGUI Emoji', sans-serif"}}>🙂</span>
          <span className="keycap-fallback-probe" style={{fontFamily: "'OMGUI Emoji', sans-serif"}}>1️⃣</span>
          <Button label="Go" variant="primary" icon={<Icon icon="search" />} />
          <Button label="Updates" endContent={<Badge label={4} variant="warning" className="updates-count" />} />
          <Badge label="Neutral" className="plain-badge" />
          <TextInput label="Search" />
          <CheckboxInput label="Option" value />
          <Slider label="Effort" value={50} />
          <ProgressBar label="Limit" data-omgui-meter="" value={90} variant="error" />
          <CodeBlock code="const answer = 1;" language="javascript" />
          <Spinner aria-label="Working" />
        </main>));
        const recipe = (...faces) => ({faces, states: Array(18).fill(0)});
        const tab = recipe({}, {bg: '#474747'}, {bg: '#474747', border: '#c5b930'},
          {bg: '#4e620c', border: '#c5b930'}, {bg: '#4e620c', border: '#123456'}, {bg: '#474747', fg: '#999999'});
        tab.states[1] = 1;
        tab.states[3] = 2;
        tab.states[7] = 3;
        tab.states[15] = 4;
        tab.states[17] = 5;
        const field = {bg: '#222222', border: '#464646', padding_x: '13'};
        const bare = {bg: '#00000000', border: '#00000000', border_width: '0'};
        const input = recipe(field, {...field, border: '#ca7134'});
        const editor = recipe(bare, {bg: '#00000000', border: '#ca7134'});
        const check = recipe({}, {bg: '#287777'});
        for (let mask = 0; mask < 18; mask++) {
          if (mask & 8) input.states[mask] = editor.states[mask] = 1;
          if (mask & 1) check.states[mask] = 1;
        }
        const snapshot = {schemaVersion: 1, revision: 'test', active: 't', profileName: 'Default', variant: 'dark',
          choices: [], notices: [], overrides: {}, sources: {},
          values: {
            'color.ground': '#10101040', 'color.warn': '#eec448', 'color.syntax.keyword': '#178bab', 'radius.row': '9',
            'color.mention': '#1869bb',
            'text.label': '21', 'font.label.family': 'Theme Test Font', 'layout.composer.width': '420',
            'icon.set': 'custom', 'motion.shimmer.cycle': '1300', 'motion.spinner.turns': '3',
            'window.ground.gradient.angle': '37', 'window.ground.gradient.stops': '[["#111133",0],["#441111",1]]',
            'window.ground.image': 'test.png', 'window.ground.opacity': '0.45',
          },
          recipes: {
            'container.side': recipe({bg: '#0b151f'}), 'container.composer': recipe({bg: '#212b35'}),
            'container.ground': {...recipe({bg: '#00000000'}), solidBg: '#101010'},
            'button.primary': recipe({bg: '#006600'}), 'tile.tab': tab,
            'input.field': input, 'editor.bare': editor, 'check.box': check,
            'slider.handle': recipe({bg: '#445566'}), 'container.badge': recipe({fg: '#9e9e9e'}),
            'meter.danger': recipe({bg: '#d0647f'}),
          },
          assets: [{kind: 'image', name: 'test.png', url: ${JSON.stringify(png)}},
            {kind: 'icon', name: 'search', url: ${JSON.stringify(png)}},
            {kind: 'font', name: 'Theme Test Font', url: ${JSON.stringify(`data:font/woff2;base64,${font.toString('base64')}`)}}],
        };
        applyTheme(snapshot, root);
        window.paint = (selector, pseudo) => getComputedStyle(document.querySelector(selector), pseudo);
        window.settle = async () => {
          await new Promise(requestAnimationFrame);
          await Promise.all(document.getAnimations().filter(animation => animation instanceof CSSTransition)
            .map(animation => animation.finished.catch(() => {})));
          return true;
        };
        window.glass = plain => applyTheme({...snapshot, values: {...snapshot.values, 'window.glass': 'true',
          'window.plain': String(plain)}}, root);
        window.motion = extra => applyTheme({...snapshot, values: {...snapshot.values, ...extra}}, root);
        window.update = () => applyTheme({...snapshot, variant: 'light', values: {...snapshot.values, 'window.plain': 'true',
          'color.ground': '#ffffff', 'color.warn': '#836700'},
          assets: [{kind: 'icon', name: 'search', url: 'https://invalid.test/glyph.png'}],
          recipes: {'container.ground': snapshot.recipes['container.ground'], 'container.badge': recipe({fg: '#6a6a6a'}),
            'container.composer': recipe({bg: '#563412'}),
            'container.side': recipe({bg: 'url(https://invalid.test/leak)', fg: 'var(--invalid)', padding_x: '1; color:red',
              shadow: '#101010', shadow_x: 'url(https://invalid.test/shadow)', 'background-image': 'url(https://invalid.test/image)'})}}, root);
        window.rejectGround = () => applyTheme({...snapshot, values: {'window.ground.image': 'test.png'},
          assets: [{kind: 'image', name: 'test.png', url: 'https://invalid.test/test.png'}]}, root);
        window.restore = () => applyTheme(null, root);
        window.ready = document.fonts.load('21px "Theme Test Font"').then(() => true);
      `},
    });
    const file = join(dir, 'fixture.html');
    await writeFile(file, `<!doctype html><html lang="en" data-astryx-theme="neutral" data-theme="dark"><head>
      <meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self'; style-src 'self'; img-src data:; font-src 'self' data:">
      <link rel="stylesheet" href="fixture.css"><script defer src="fixture.js"></script></head><body><section id="root"></section></body></html>`);
    const result = spawnSync(executable, ['--disable-background-networking', fileURLToPath(import.meta.url), file], {stdio: 'inherit', timeout: 15000});
    if (result.error) throw result.error;
    process.exitCode = result.status ?? 1;
  } finally { await rm(dir, {recursive: true, force: true}); }
}
