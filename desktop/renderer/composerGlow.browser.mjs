// From desktop: xvfb-run -a node renderer/composerGlow.browser.mjs
// Set OMGUI_GLOW_SCREENSHOTS=1 to also save the visible states under the temporary directory.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {setTimeout as sleep} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const require = createRequire(import.meta.url);

if (process.versions.electron) {
  const {app, BrowserWindow} = require('electron');
  const file = process.argv.at(-1);
  app.setPath('userData', join(dirname(file), 'electron'));
  void app.whenReady().then(async () => {
    const window = new BrowserWindow({width: 800, height: 260, useContentSize: true});
    const {webContents} = window;
    await window.loadFile(file);
    const run = source => webContents.executeJavaScript(source, true);
    const renderer = webContents.getOSProcessId();
    const shots = process.env.OMGUI_GLOW_SCREENSHOTS === '1' && await mkdtemp(join(tmpdir(), 'omgui-glow-shots-'));
    if (shots) console.log('Screenshots:', shots);
    const features = app.getGPUFeatureStatus();
    console.log('Canvas 2D:', features['2d_canvas'] ?? features.canvas, '| Compositing:', features.gpu_compositing,
      '| CPU: % of one core; memory: working set');

    let baseline;
    for (const mode of ['disabled', 'working', 'hidden', 'reduced', 'waiting', 'voice']) {
      if (mode === 'hidden') {
        // Hide a running animation, not an already idle or unmounted composer.
        window.hide();
        await run('visibility(true)');
        await run('draws = 0');
      } else {
        if (mode === 'voice') {
          const [bass, treble] = await run('startVoice()');
          console.log('180 Hz / 4000 Hz:', bass, treble);
          assert.ok(bass.level > 0 && treble.level > 0, 'the MediaStream carries both tones');
          assert.ok(bass.low > bass.high && bass.low > treble.low, 'low band responds to bass');
          assert.ok(treble.high > treble.low && treble.high > bass.high, 'high band responds to treble');
        }
        await run(`renderMode('${mode}')`);
        await sleep(180);
        const geometry = await run('geometry()');
        baseline ??= geometry;
        assert.deepEqual(geometry, baseline, `${mode} moved a composer control`);
        if (mode !== 'disabled') {
          const state = await run(`document.querySelector('canvas.composer-glow')?.dataset.state`);
          assert.equal(state, mode === 'reduced' ? 'working' : mode);
        }
      }

      // No renderer polling, screenshots or layout reads inside the measurement interval.
      const initial = await run('draws');
      const before = app.getAppMetrics();
      const start = performance.now();
      await sleep(1200);
      const seconds = (performance.now() - start) / 1000;
      const after = app.getAppMetrics();
      const total = await run('draws');
      function usage(process) {
        if (!process) return 'n/a';
        const previous = before.find(item => item.pid === process.pid);
        const cpuSeconds = process.cpu.cumulativeCPUUsage - previous?.cpu.cumulativeCPUUsage;
        const cpu = Number.isFinite(cpuSeconds) ? (100 * cpuSeconds / seconds).toFixed(1) + '%'
          : process.cpu.percentCPUUsage.toFixed(3) + '% (Electron)';
        return `${cpu}, ${(process.memory.workingSetSize / 1024).toFixed(1)} MiB`;
      }
      const tab = after.find(item => item.pid === renderer);
      assert.ok(tab, 'missing renderer metrics');
      console.log(`${mode}: ${((total - initial) / seconds).toFixed(1)} draws/s, renderer ${usage(tab)}, GPU ${usage(after.find(item => item.type === 'GPU'))}`);
      if (mode === 'disabled' || mode === 'hidden') assert.equal(total, 0, `${mode} must not draw`);
      else if (mode === 'reduced') assert.ok(total <= 1, `reduced motion drew ${total} frames`);
      else assert.ok(total - initial > 1, `${mode} must animate`);
      if (mode === 'voice') assert.ok(await run('samples > 1'), 'voice frames read the live analyser');
      if (mode === 'hidden') {
        window.show();
        await run('visibility(false)');
        await sleep(180);
        assert.ok(await run('draws > 0'), 'animation resumes on show');
      } else if (shots) {
        await writeFile(join(shots, mode + '.png'), (await webContents.capturePage()).toPNG());
      }
    }
    for (const palette of ['white', 'custom']) {
      const [red, green, blue] = await run(`verifyPalette('${palette}')`);
      assert.ok(red > 0 && (palette === 'white' ? red === green && red === blue : green === 0 && blue === 0),
        `unexpected ${palette} glow: ${red}, ${green}, ${blue}`);
    }
    for (const mode of ['working', 'waiting', 'voice']) {
      await run(`renderMode('${mode}', 'lime', false)`);
      assert.equal(await run(`document.querySelector('canvas.composer-glow') === null`), true, `${mode} toggle`);
    }
    await run(`renderMode('disabled')`);
    await sleep(180);
    assert.equal(await run('draws'), 0, 'disabling a running glow stops drawing');
    window.destroy();
    app.quit();
  }).catch(error => {
    console.error(error);
    app.exit(1);
  });
} else {
  const {build} = await import('esbuild');
  const directory = await mkdtemp(join(tmpdir(), 'omgui-composer-glow-'));
  try {
    const workingDir = fileURLToPath(new URL('../', import.meta.url));
    const file = join(directory, 'fixture.html');
    await build({
      absWorkingDir: workingDir, bundle: true, platform: 'browser', target: 'es2022', jsx: 'automatic',
      define: {'process.env.NODE_ENV': '"production"'}, loader: {'.woff2': 'file'}, outfile: join(directory, 'fixture.js'),
      stdin: {resolveDir: workingDir, loader: 'tsx', contents: `
        import '@astryxdesign/core/reset.css';
        import '@astryxdesign/core/astryx.css';
        import '@astryxdesign/theme-neutral/fonts.css';
        import '@astryxdesign/theme-neutral/theme.css';
        import {createRoot} from 'react-dom/client';
        import {flushSync} from 'react-dom';
        import {Button} from '@astryxdesign/core/Button';
        import {ChatComposer} from '@astryxdesign/core/Chat';
        import {VStack} from '@astryxdesign/core/Layout';
        import {ComposerTextarea} from './renderer/ComposerTextarea';
        import {ComposerGlow} from './renderer/ComposerGlow';
        import {publishGlowSettings} from './renderer/composerGlowSettings';
        import {createSpectrum} from './renderer/voicePeer';
        import './renderer/workspace.css';
        import './renderer/theme.css';

        // Count actual paints, not animation callbacks (which may skip a frame).
        const clear = CanvasRenderingContext2D.prototype.clearRect;
        CanvasRenderingContext2D.prototype.clearRect = function(x, y, w, h) {
          if (this.canvas.classList.contains('composer-glow')) window.draws++;
          clear.call(this, x, y, w, h);
        };
        window.visibility = hidden => new Promise(resolve => {
          if (document.hidden === hidden) resolve();
          else document.addEventListener('visibilitychange', () => resolve(), {once: true});
        });
        let voice;
        window.startVoice = async () => {
          const audio = new AudioContext();
          const oscillator = audio.createOscillator();
          const gain = audio.createGain();
          gain.gain.value = .1;
          const sink = audio.createMediaStreamDestination();
          oscillator.connect(gain).connect(sink);
          const spectrum = createSpectrum(audio, sink.stream);
          await audio.resume();
          oscillator.start();
          async function tone(hz) {
            oscillator.frequency.value = hz;
            // Advance the analyser's smoothing across multiple audio buffers.
            for (let i = 0; i < 20; i++) {
              await new Promise(resolve => setTimeout(resolve, 20));
              spectrum.sample();
            }
            return {...spectrum.sample()};
          }
          window.samples = 0;
          voice = {sample() { window.samples++; return spectrum.sample(); }};
          return [await tone(180), await tone(4000)];
        };
        const root = createRoot(document.querySelector('#root'));
        const ref = {current: null};
        const value = 'Review the changes and summarize the results.';
        window.renderMode = async (mode, palette = 'sunset', active = true) => {
          window.draws = 0;
          const state = mode === 'voice' ? undefined : mode === 'waiting' ? 'waiting' : 'working';
          flushSync(() => {
            publishGlowSettings({enabled: mode !== 'disabled', working: active, waiting: active, voice: active,
              palette, colors: Array(3).fill('#ff0000'), source: 'microphone'}, mode === 'reduced');
            root.render(<VStack gap={2} className="composer-area">
              <ChatComposer value={value} density="compact" elevation="none" className="conversation-composer"
                input={<VStack gap={2}>
                  <ComposerGlow state={state} voice={mode === 'voice' ? voice : null} />
                  <ComposerTextarea ref={ref} aria-label="Message" rows={1} className="composer-input" value={value} readOnly />
                </VStack>}
                footerActions={<Button label="Attach" size="sm" variant="ghost" />}
                sendButton={<Button label="Send" size="sm" variant="primary" />} />
            </VStack>);
          });
          await document.fonts.ready;
        };
        window.verifyPalette = async palette => {
          await renderMode('reduced', palette);
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
          const canvas = document.querySelector('canvas.composer-glow');
          const pixels = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
          const sum = [0, 0, 0];
          for (let i = 0; i < pixels.length; i += 4) {
            if (pixels[i + 3] > 30) for (let j = 0; j < 3; j++) sum[j] += pixels[i + j];
          }
          return sum;
        };
        window.geometry = () => {
          const composer = document.querySelector('.conversation-composer > :has(.composer-input)');
          const controls = document.querySelectorAll('.conversation-composer :is(textarea,button)');
          if (controls.length < 3) throw Error('Missing composer controls');
          return [composer, ...controls].map(element => {
            const {x, y, width, height} = element.getBoundingClientRect();
            if (!width || !height || !element.contains(document.elementFromPoint(x + width / 2, y + height / 2))) {
              throw Error('Composer control obscured: ' + element.outerHTML);
            }
            return [x, y, width, height];
          });
        };
      `},
    });
    await writeFile(file, `<!doctype html><html lang="en" data-astryx-theme="neutral" data-theme="dark"><head>
      <meta charset="utf-8"><link rel="stylesheet" href="fixture.css"><script defer src="fixture.js"></script>
      </head><body><main class="workspace"><section id="root" class="standalone-composer"></section></main></body></html>`);
    const result = spawnSync(process.env.ELECTRON_BINARY ?? require('electron'),
      ['--disable-background-networking', fileURLToPath(import.meta.url), file], {stdio: 'inherit', timeout: 20000});
    if (result.error) throw result.error;
    process.exitCode = result.status ?? 1;
  } finally {
    await rm(directory, {recursive: true, force: true});
  }
}
