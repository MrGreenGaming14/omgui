import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import type {ComposerGlowSettings} from '../shared/api';
import {publishGlowSettings, useGlowSettings} from './composerGlowSettings';

test('custom glow color changes and motion overrides reach the composer independently', () => {
  const glow: ComposerGlowSettings = {enabled: true, working: true, waiting: true, voice: true,
    palette: 'custom', source: 'both', colors: ['#ffffff', '#ffff00', '#ff0000']};
  function Preview() {
    const settings = useGlowSettings();
    return settings?.reduceMotion ? 'still' : settings?.glow.colors[2];
  }
  publishGlowSettings(glow, null);
  assert.equal(renderToStaticMarkup(<Preview />), '#ff0000');
  const updated: ComposerGlowSettings = {...glow, colors: ['#ffffff', '#ffff00', '#00ff00']};
  publishGlowSettings(updated, null);
  assert.equal(renderToStaticMarkup(<Preview />), '#00ff00');
  publishGlowSettings(updated, true);
  assert.equal(renderToStaticMarkup(<Preview />), 'still');
});
