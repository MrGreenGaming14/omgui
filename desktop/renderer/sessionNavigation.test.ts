import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../shared/api';
import {groupSessions, sessionSections} from './history';
import {sessionDestination, stepProjectSession} from './sessionNavigation';

const baseRow: SessionRow = {
  id: 'session-id',
  title: 'Example session',
  project: null,
  harness: null,
  node: 'local',
  waiting: false,
  bound: false,
  updated: 0,
};

test('first session follows sidebar order and skips reselecting the first row', () => {
  const pin = {...baseRow, id: 'pin', title: 'Pinned'};
  const collapsed = {...baseRow, id: 'collapsed', title: 'Collapsed', project: 'A'};
  const shown = {...baseRow, id: 'shown', title: 'Shown', project: 'B'};
  const recent = {...baseRow, id: 'recent', title: 'Recent'};
  const expanded = new Map([['A', false], ['B', true]]);
  const all = sessionSections(groupSessions([recent, collapsed, shown, pin], [], new Set([pin.id])), false, expanded, recent.id);
  assert.equal(sessionDestination(all, recent.id, 'session.first'), pin.id);
  assert.equal(sessionDestination(all, collapsed.id, 'session.first'), pin.id);
  assert.equal(sessionDestination(all, null, 'session.first'), pin.id);
  assert.equal(sessionDestination(all, pin.id, 'session.first'), undefined);

  // Without pins, a collapsed project is skipped for the first open one.
  const unpinned = sessionSections(groupSessions([recent, collapsed, shown], [], null), false, expanded, recent.id);
  assert.equal(sessionDestination(unpinned, recent.id, 'session.first'), shown.id);
  // Open projects count in the order the sidebar shows them (e.g. after pinned projects sort first).
  const bothOpen = sessionSections(groupSessions([recent, collapsed, shown], [], null), false, new Map(), recent.id);
  for (const entry of bothOpen.projects) entry.open = true;
  assert.equal(sessionDestination(bothOpen, recent.id, 'session.first'), collapsed.id);
  bothOpen.projects.reverse();
  assert.equal(sessionDestination(bothOpen, recent.id, 'session.first'), shown.id);

  // A search opens every project; the first match wins whether the selection is filtered out or below it.
  const terms = ['shown'];
  const filtered = sessionSections(groupSessions([recent, collapsed, shown], terms, null), true, expanded, recent.id);
  assert.equal(sessionDestination(filtered, recent.id, 'session.first'), shown.id);
  const searchAll = sessionSections(groupSessions([recent, collapsed, shown], [], null), true, expanded, shown.id);
  assert.equal(sessionDestination(searchAll, shown.id, 'session.first'), collapsed.id);

  assert.equal(sessionDestination(sessionSections(groupSessions([recent], [], null), false, expanded, null), null, 'session.first'), recent.id);
  assert.equal(sessionDestination(sessionSections(groupSessions([], ['none'], null), true, expanded, null), null, 'session.first'), undefined);
});

test('stepProjectSession selects the first session of the next or previous non-empty project group', () => {
  const a1 = {...baseRow, id: 'a1', project: 'Alpha'};
  const a2 = {...baseRow, id: 'a2', project: 'Alpha'};
  const c1 = {...baseRow, id: 'c1', project: 'Gamma'};
  const d1 = {...baseRow, id: 'd1', project: 'Delta'};
  const groups = {pinned: [], recent: [], projects: new Map([
    ['Alpha', [a1, a2]], ['Beta', []], ['Gamma', [c1]], ['Delta', [d1]],
  ])};
  const atA2 = sessionSections(groups, false, new Map(), a2.id);
  assert.equal(stepProjectSession(atA2, a2.id, true), c1.id);
  assert.equal(stepProjectSession(atA2, a2.id, false), d1.id);
  // A following command in the same button run still sees the original rendered selection at A2.
  assert.equal(sessionDestination(atA2, c1.id, 'project.next', 'Gamma'), d1.id);
  assert.equal(sessionDestination(atA2, null, 'project.previous', null), d1.id);

  const atD1 = sessionSections(groups, false, new Map(), d1.id);
  assert.equal(stepProjectSession(atD1, d1.id, true), a1.id);
  assert.equal(stepProjectSession(atD1, d1.id, false), c1.id);

  const noneActive = sessionSections(groups, false, new Map(), null);
  assert.equal(stepProjectSession(noneActive, null, true), a1.id);
  assert.equal(stepProjectSession(noneActive, null, false), d1.id);

  // Single non-empty project: selects first session if on another session, undefined if already on first
  const singleProject = sessionSections(groupSessions([a1, a2], [], null), false, new Map(), a2.id);
  assert.equal(stepProjectSession(singleProject, a2.id, true), a1.id);
  assert.equal(stepProjectSession(singleProject, a1.id, true), undefined);

  // No project groups or only empty projects
  const onlyEmpty = sessionSections({pinned: [], projects: new Map([['Empty', []]]), recent: []}, false, new Map(), null);
  assert.equal(stepProjectSession(onlyEmpty, null, true), undefined);
  assert.equal(stepProjectSession(onlyEmpty, null, false), undefined);
});
