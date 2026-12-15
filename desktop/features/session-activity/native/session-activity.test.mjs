import assert from 'node:assert/strict';
import {mkdtemp, rm} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';

const native = createRequire(import.meta.url)('../../../native/omgui_app.node');

test('Session Activity projects imported journal records and does not cross the local profile boundary', async () => {
  const root = await mkdtemp(join(tmpdir(), 'omgui-activity-import-'));
  const profile = join(root, 'profile');
  const otherProfile = join(root, 'without-local-journal');
  const timeline = async (id, revision = null) => JSON.parse(await native.sessionTimeline(profile, id, revision));
  const importActivity = async (fixture, harness) => {
    const id = await native.importSession(profile, fileURLToPath(fixture));
    const snapshot = await timeline(id);
    assert.equal(snapshot.harness, harness);
    assert.equal(snapshot.live, false);
    assert.equal(snapshot.reset, true);
    return {id, snapshot};
  };

  try {
    const omp = await importActivity(new URL('../../../../crates/omgui-harness/fixtures/omp/native/call_timing.jsonl', import.meta.url), 'omp');
    const calls = omp.snapshot.rows.filter(row => row.kind === 'call');
    assert.equal(calls.length, 4);
    assert.equal(calls[0].started, 1771236001000);
    assert.equal(calls[1].started, calls[0].started);
    assert.equal(calls[1].ended, 1771236004000);
    assert.equal(calls[0].turn, calls[1].turn);
    assert.equal(calls[0].parent, calls[0].turn, 'the first call belongs to the turn, not the second call');
    assert.equal(calls[1].parent, calls[0].parent, 'parallel calls are siblings');
    await assert.rejects(native.sessionTimeline(otherProfile, omp.id, null));
    await assert.rejects(native.sessionTimeline(profile, '../profile', null), /Invalid local session id/);

    const reported = await importActivity(new URL('../../../../crates/omgui-harness/fixtures/omp/native/18.22.2.jsonl', import.meta.url), 'omp');
    assert.equal(reported.snapshot.rows.find(row => row.kind === 'model' && row.usage)?.usage.total, 4535);

    const claude = await importActivity(
      new URL('../../../../crates/omgui-harness/fixtures/claude/native/11111111-2222-4333-8444-555555555555.jsonl', import.meta.url), 'claude-code');
    const codex = await importActivity(new URL('../../../../crates/omgui-harness/fixtures/codex/rollout-basic.jsonl', import.meta.url), 'codex');
    for (const [{id, snapshot}, text] of [[claude, /Invented summary/], [codex, /counted seed packets/]]) {
      const compaction = snapshot.rows.find(row => row.kind === 'compaction');
      assert.ok(compaction?.covers?.length);
      assert.ok(compaction.covers.every(id => snapshot.rows.some(row => row.id === id && row.kind === 'turn')));
      const chat = JSON.parse(await native.transcript(profile, id));
      assert.match(chat.messages.find(row => row.id === compaction.chat)?.text ?? '', text);
    }

    const opencode = await importActivity(new URL('../../../../crates/omgui-harness/fixtures/opencode/native.json', import.meta.url), 'opencode');
    const failure = opencode.snapshot.rows.find(row => row.kind === 'call' && row.status === 'error');
    assert.equal(failure?.durationMs, 1);
    assert.equal(failure?.chat, failure?.id);
    const current = await timeline(omp.id, omp.snapshot.revision);
    assert.equal(current.reset, false);
    assert.deepEqual(current.rows, []);
    await native.deleteSession(profile, omp.id);
    await assert.rejects(timeline(omp.id, omp.snapshot.revision));
  } finally {
    await native.shutdown(profile);
    await native.shutdown(otherProfile);
    await rm(root, {recursive: true, force: true});
  }
});
