import assert from 'node:assert/strict';
import {test} from 'node:test';
import {GlowCadence} from './glowPainter';

// One second of display callbacks at Chromium's rounded timestamp precision.
function draws(cadence: GlowCadence, hz: number, start = 0, missed?: number) {
  const frames: number[] = [];
  for (let i = 1; i <= hz; i++) {
    if (i !== missed && cadence.due(start + Math.round(i * 10_000 / hz) / 10)) frames.push(i);
  }
  return frames;
}

for (const mode of ['working', 'waiting', 'voice'] as const) {
  for (const hz of [40, 60, 90, 120, 144]) {
    test(`${mode} uses the nearest display frames at ${hz} Hz`, () => {
      const cadence = new GlowCadence(mode);
      cadence.reset(0);
      const fps = Math.min(hz, mode === 'waiting' ? 30 : 60);
      const frames = draws(cadence, hz);
      assert.equal(frames.length, fps);
      frames.forEach((frame, i) => assert.ok(Math.abs(frame - (i + 1) * hz / fps) <= 0.5 + 1e-9,
        `draw ${i + 1} at display frame ${frame}`));
    });
  }
}

test('a missed refresh does not upset subsequent deadlines', () => {
  const cadence = new GlowCadence('working');
  cadence.reset(0);
  const frames = draws(cadence, 144, 0, 101);
  assert.equal(frames.length, 60);
  assert.deepEqual(frames.slice(40, 44), [98, 102, 103, 106]);
});

test('a stall drops the backlog and a change of refresh rate keeps the working glow in sync', () => {
  const cadence = new GlowCadence('working');
  cadence.reset(0);
  assert.equal(draws(cadence, 144).length, 60);
  assert.ok(cadence.due(1300));
  const resumed = draws(cadence, 144, 1300);
  assert.equal(resumed[0], 2);
  assert.equal(resumed.length, 60);
  assert.equal(draws(cadence, 60, 2300).length, 60);
});
