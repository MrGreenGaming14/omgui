import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../../../app/shared/api';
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

test('unrelated session shortcuts never select the first visible chat', () => {
  const sections = sessionSections(groupSessions([baseRow], [], null), false, new Map(), null);
  assert.equal(Reflect.apply(sessionDestination, null, [sections, null, 'session.interrupt']), undefined);
});

test('next session steps forward across pinned, open projects, and recents and wraps', () => {
  const pin = {...baseRow, id: 'pin', title: 'Pinned'};
  const shown = {...baseRow, id: 'shown', title: 'Shown', project: 'A'};
  const hidden = {...baseRow, id: 'hidden', title: 'Hidden', project: 'B'};
  const recent = {...baseRow, id: 'recent', title: 'Recent'};
  const groups = groupSessions([recent, shown, hidden, pin], [], new Set([pin.id]));
  const expanded = new Map([['A', true], ['B', false]]);
  const sections = sessionSections(groups, false, expanded, pin.id);

  assert.equal(sessionDestination(sections, pin.id, 'session.next'), shown.id);
  assert.equal(sessionDestination(sections, shown.id, 'session.next'), recent.id);
  assert.equal(sessionDestination(sections, recent.id, 'session.next'), pin.id);
  assert.equal(sessionDestination(sections, null, 'session.next'), pin.id);
  assert.equal(sessionDestination(sections, hidden.id, 'session.next'), pin.id);

  const single = sessionSections(groupSessions([recent], [], null), false, expanded, recent.id);
  assert.equal(sessionDestination(single, recent.id, 'session.next'), undefined);
  const empty = sessionSections(groupSessions([], [], null), false, expanded, null);
  assert.equal(sessionDestination(empty, null, 'session.next'), undefined);
});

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

  const unpinned = sessionSections(groupSessions([recent, collapsed, shown], [], null), false, expanded, recent.id);
  assert.equal(sessionDestination(unpinned, recent.id, 'session.first'), shown.id);
  const bothOpen = sessionSections(groupSessions([recent, collapsed, shown], [], null), false, new Map(), recent.id);
  for (const entry of bothOpen.projects) entry.open = true;
  assert.equal(sessionDestination(bothOpen, recent.id, 'session.first'), collapsed.id);
  bothOpen.projects.reverse();
  assert.equal(sessionDestination(bothOpen, recent.id, 'session.first'), shown.id);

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
  const c2 = {...baseRow, id: 'c2', project: 'Gamma'};
  const groups = groupSessions([a1, a2, c1, c2], [], null);
  groups.projects.set('Beta', []);
  const ordered = new Map([
    ['Alpha', groups.projects.get('Alpha')!],
    ['Beta', groups.projects.get('Beta')!],
    ['Gamma', groups.projects.get('Gamma')!],
  ]);
  groups.projects = ordered;

  const atA2 = sessionSections(groups, false, new Map(), a2.id);
  assert.equal(stepProjectSession(atA2, a2.id, true), c1.id);
  assert.equal(stepProjectSession(atA2, a2.id, false), c1.id);
  assert.equal(sessionDestination(atA2, c1.id, 'project.next', 'Gamma'), a1.id);
  assert.equal(sessionDestination(atA2, null, 'project.previous', null), c1.id);

  const atC1 = sessionSections(groups, false, new Map(), c1.id);
  assert.equal(stepProjectSession(atC1, c1.id, true), a1.id);
  assert.equal(stepProjectSession(atC1, c1.id, false), a1.id);

  const noneActive = sessionSections(groups, false, new Map(), null);
  assert.equal(stepProjectSession(noneActive, null, true), a1.id);
  assert.equal(stepProjectSession(noneActive, null, false), c1.id);

  const singleProject = sessionSections(groupSessions([a1, a2], [], null), false, new Map(), a2.id);
  assert.equal(stepProjectSession(singleProject, a2.id, true), a1.id);
  assert.equal(stepProjectSession(singleProject, a1.id, true), undefined);

  const onlyEmpty = sessionSections({pinned: [], projects: new Map([['Empty', []]]), recent: []}, false, new Map(), null);
  assert.equal(stepProjectSession(onlyEmpty, null, true), undefined);
  assert.equal(stepProjectSession(onlyEmpty, null, false), undefined);
});
