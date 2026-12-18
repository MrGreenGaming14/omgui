import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {formatRelativeTime} from '../../../ui/history';
import {ListNotice} from '../../../ui/HistoryList';
import {transferFailure} from './SessionsScreen';
import type {SessionRow} from '../../../app/shared/api';
import {
  canExportNativeSession,
  filterSessions,
  formatSessionMeta,
  resolveExportTarget,
  sessionStatusLabel,
} from './sessionsScreenModel';

test('failed transfers announce an alert even when the error has no message', () => {
  const notice = transferFailure('import', new TypeError());
  const markup = renderToStaticMarkup(createElement(ListNotice, {error: notice.error, children: notice.message}));
  assert.match(markup, /role="alert"/);
  assert.match(markup, /import: TypeError/);
  assert.equal(transferFailure('export', new Error('disk full')).message, "Can't export: disk full");
  assert.equal(transferFailure('import', null).message, "Can't import: null");
});

function makeRow(overrides: Partial<SessionRow> = {}): SessionRow {
  return {
    id: 's1',
    title: 'Implement tile parity',
    project: 'omgui',
    harness: 'omp',
    node: 'local',
    waiting: false,
    working: false,
    bound: false,
    updated: 1_800_000_000_000,
    ...overrides,
  };
}

test('filterSessions matches title, project, harness and id and puts pinned sessions first', () => {
  const rows = [
    makeRow({id: 's1', title: 'Alpha task', project: 'Orchard', harness: 'omp'}),
    makeRow({id: 's2', title: 'Beta bugfix', project: 'Station', harness: 'codex'}),
    makeRow({id: 's3', title: 'Gamma review', project: 'Orchard', harness: 'claude-code'}),
  ];
  assert.deepEqual(
    filterSessions(rows, '', new Set(['s3'])).map(row => row.id),
    ['s3', 's1', 's2'],
  );
  assert.deepEqual(
    filterSessions(rows, 'orchard claude', null).map(row => row.id),
    ['s3'],
  );
  assert.deepEqual(
    filterSessions(rows, 's2', null).map(row => row.id),
    ['s2'],
  );
});

test('sessionStatusLabel and formatSessionMeta prioritize waiting, working, done and pinned states', () => {
  const now = 1_800_000_120_000;
  assert.equal(sessionStatusLabel(makeRow({waiting: true, working: true}), true), 'Needs you');
  assert.equal(sessionStatusLabel(makeRow({working: true}), true), 'Running');
  assert.equal(sessionStatusLabel(makeRow({done: true}), false), 'Done');
  assert.equal(sessionStatusLabel(makeRow(), true), 'Pinned');
  assert.equal(sessionStatusLabel(makeRow(), false), null);

  const meta = formatSessionMeta(makeRow({project: null, harness: 'codex', working: true}), now, false);
  assert.equal(meta, 'No project · codex · 2m ago · Running');
  assert.equal(formatRelativeTime(0, now), 'unknown time');
  assert.equal(formatRelativeTime(now - 10_000, now), 'just now');
  assert.equal(formatRelativeTime(now - 3 * 3_600_000, now), '3h ago');
});

test('canExportNativeSession and resolveExportTarget respect harness support and active selection', () => {
  const omp = makeRow({id: 's1', harness: 'omp'});
  const acp = makeRow({id: 's2', harness: 'acp'});
  const unstarted = makeRow({id: 's3', harness: null});

  assert.equal(canExportNativeSession(omp), true);
  assert.equal(canExportNativeSession(acp), false);
  assert.equal(canExportNativeSession(unstarted), false);
  assert.equal(canExportNativeSession(undefined), false);

  assert.equal(resolveExportTarget([omp, acp], 's1', null)?.id, 's1');
  assert.equal(resolveExportTarget([omp, acp], 's1', 's2')?.id, 's2');
  assert.equal(resolveExportTarget([omp], 's1', 'missing'), undefined);
  assert.equal(resolveExportTarget([omp], null, null), undefined);
});
