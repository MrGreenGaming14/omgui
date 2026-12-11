import assert from 'node:assert/strict';
import {test} from 'node:test';
import {layoutJamGraph, NODE_HEIGHT, NODE_WIDTH, positionJamGraph} from './jamGraphLayout';

const nodes = (...ids: string[]) => ids.map(id => ({id}));

test('parallel branches advance to one join and keep both dependency labels', () => {
  const graph = layoutJamGraph(nodes('join', 'worker-b', 'start', 'worker-a'), [
    {from: 'start', to: 'worker-a', label: 'ready'},
    {from: 'start', to: 'worker-b', label: 'ready'},
    {from: 'worker-a', to: 'join', label: 'after'},
    {from: 'worker-b', to: 'join', label: 'after'},
    {from: 'start', to: 'join', label: 'ready'},
  ]);
  const [join, b, start, a] = graph.nodes;
  assert.equal(a.x, b.x);
  assert.ok(Math.abs(a.y - b.y) >= NODE_HEIGHT);
  assert.ok(a.x >= start.x + NODE_WIDTH && join.x >= a.x + NODE_WIDTH);
  const [fromA, fromB, bypass] = graph.incoming[0];
  assert.deepEqual(graph.incoming[0].map(edge => [edge.from, edge.to, edge.label, edge.back]), [
    [3, 0, 'after', false], [1, 0, 'after', false], [2, 0, 'ready', false],
  ]);
  assert.ok(fromA.labelX >= a.x + NODE_WIDTH && fromA.labelX < join.x);
  assert.notEqual(fromA.labelY, fromB.labelY);
  assert.ok(bypass.labelY > Math.max(a.y, b.y) + NODE_HEIGHT);
  assert.deepEqual(graph.outgoing[0], []);
});

test('visit-limited cycle returns do not reverse the forward path', () => {
  const graph = layoutJamGraph(nodes('fix', 'check', 'review'), [
    {from: 'fix', to: 'check', label: 'done', maxVisits: 3},
    {from: 'check', to: 'fix', label: 'fail'},
    {from: 'check', to: 'review', label: 'pass', maxVisits: 2},
    {from: 'check', to: 'check', label: 'retry', maxVisits: 4},
  ]);
  assert.ok(graph.nodes[0].x > graph.nodes[1].x);
  assert.ok(graph.nodes[2].x > graph.nodes[1].x);
  assert.deepEqual(graph.edges.map(edge => [edge.from, edge.to, edge.text, edge.back]), [
    [0, 1, 'done  max 3', true], [1, 0, 'fail', false], [1, 2, 'pass  max 2', false], [1, 1, 'retry  max 4', true],
  ]);
  const retry = graph.edges[3];
  assert.ok(retry.labelY < graph.nodes[1].y);
  assert.ok(graph.bounds.y < retry.labelY);
});

test('parallel outcome labels have separate rows and absent endpoints yield no edge', () => {
  const graph = layoutJamGraph(nodes('prep', 'publish'), [
    {from: 'prep', to: 'publish', label: 'approved'},
    {from: 'prep', to: 'publish', label: 'already done'},
    {from: 'publish', to: 'prep', label: 'try again'},
    {from: 'prep', to: 'missing', label: 'invalid'},
  ]);
  assert.deepEqual(graph.edges.map(edge => [edge.label, edge.back]), [
    ['approved', false], ['already done', false], ['try again', true],
  ]);
  assert.ok(Math.abs(graph.edges[0].labelY - graph.edges[1].labelY) >= 16);
  for (const {labelX, labelY, labelWidth} of graph.edges) {
    assert.ok(labelX - labelWidth / 2 >= graph.bounds.x);
    assert.ok(labelX + labelWidth / 2 <= graph.bounds.x + graph.bounds.width);
    assert.ok(labelY >= graph.bounds.y && labelY <= graph.bounds.y + graph.bounds.height);
  }
});

test('a dragged node reconnects across reversed ranks and fits negative coordinates', () => {
  const start = layoutJamGraph(nodes('start', 'finish', 'other', 'last'), [
    {from: 'start', to: 'finish', label: 'ready'},
    {from: 'other', to: 'last', label: 'unrelated'},
  ]);
  const finish = {x: -500, y: -180};
  const moved = positionJamGraph(start, i => i === 1 ? finish : undefined);
  const [route, unrelated] = moved.edges;
  const center = NODE_HEIGHT / 2;
  assert.match(route.path, new RegExp(`^M${start.nodes[0].x},${start.nodes[0].y + center} `));
  assert.match(route.path, new RegExp(` ${finish.x + NODE_WIDTH},${finish.y + center}$`));
  assert.ok(route.labelX > finish.x + NODE_WIDTH && route.labelX < start.nodes[0].x);
  assert.ok(route.labelY < start.edges[0].labelY);
  assert.equal(unrelated.path, start.edges[1].path);
  assert.equal(moved.bounds.x, finish.x);
  assert.equal(moved.bounds.y, finish.y);
});

test('parallel labels stay separate when manual placements close the gap between cards', () => {
  const start = layoutJamGraph(nodes('prep', 'publish'), [
    {from: 'prep', to: 'publish', label: 'approved'},
    {from: 'prep', to: 'publish', label: 'already done'},
  ]);
  const moved = positionJamGraph(start, i => ({x: 200, y: i === 0 ? 180 : 360}));
  const [a, b] = moved.edges;
  assert.ok(Math.abs(a.labelY - b.labelY) >= 16);
  assert.ok(moved.bounds.x > 0 && moved.bounds.y > 0);
  for (const {labelY} of moved.edges) {
    assert.ok(labelY < 180 || labelY > 360 + NODE_HEIGHT);
    assert.ok(labelY - 8 >= moved.bounds.y && labelY + 8 <= moved.bounds.y + moved.bounds.height);
  }
});
