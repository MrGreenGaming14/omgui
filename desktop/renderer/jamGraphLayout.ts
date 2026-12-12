import type {DetailedJamRun, JamNode} from '../shared/jam';

export const NODE_WIDTH = 208;
export const NODE_HEIGHT = 92;
export const COLUMN_PITCH = NODE_WIDTH + 96;
export const ROW_PITCH = 136;
const LABEL_PITCH = 22;
const RAIL_PITCH = 9;
const RAIL_INSET = 18;

type Edge = DetailedJamRun['edges'][number];
type Point = {x: number; y: number};
type Box = Point & {width: number; height: number};
type Route = Draft & {
  direct: boolean; path: string; labelX: number; labelY: number; bounds: Box;
};

export type GraphLayout = {
  nodes: Point[];
  edges: Route[];
  incoming: Route[][];
  outgoing: Route[][];
  bounds: Box;
};

type Link = {index: number; from: number; to: number};
type Draft = Link & {
  back: boolean; text: string; label: string; labelWidth: number;
  start: Point; end: Point; railStart: number; railEnd: number; laneY: number;
};

function lists<T>(length: number): T[][] {
  return Array.from({length}, (): T[] => []);
}

// As in Iced, bounded transitions may close a loop; when they do, keep the
// dependency arrow, but don't count it toward the forward layout's rank.
function ranks(count: number, links: Link[], edges: readonly Edge[]) {
  const forward = lists<number>(count);
  const deferred: Link[] = [];
  const incoming = new Uint32Array(count);
  const add = (from: number, to: number) => { forward[from].push(to); incoming[to]++; };
  for (const link of links) {
    if (edges[link.index].maxVisits !== undefined) deferred.push(link);
    else add(link.from, link.to);
  }

  const seen = new Uint32Array(count);
  const pending: number[] = [];
  let stamp = 0;
  for (const {from, to} of deferred) {
    stamp++;
    pending.push(to);
    seen[to] = stamp;
    let loop = false;
    while (pending.length) {
      const at = pending.pop()!;
      if (at === from) { loop = true; break; }
      for (const next of forward[at]) {
        if (seen[next] === stamp) continue;
        seen[next] = stamp;
        pending.push(next);
      }
    }
    pending.length = 0;
    if (!loop) add(from, to);
  }

  // A snapshot without visit limits can still contain a cycle. Break only
  // DFS back edges for ranking; all original edges are routed below.
  const marks = new Uint8Array(count);
  const cursor = new Uint32Array(count);
  const visit = (start: number) => {
    if (marks[start]) return;
    pending.push(start);
    marks[start] = 1;
    while (pending.length) {
      const at = pending[pending.length - 1];
      const i = cursor[at]++;
      if (i === forward[at].length) {
        marks[at] = 2;
        pending.pop();
        continue;
      }
      const next = forward[at][i];
      if (marks[next] === 1) {
        forward[at][i] = -1;
        incoming[next]--;
      } else if (!marks[next]) {
        marks[next] = 1;
        pending.push(next);
      }
    }
  };
  for (let i = 0; i < count; i++) if (!incoming[i]) visit(i);
  for (let i = 0; i < count; i++) visit(i);

  const rank = new Uint32Array(count);
  for (let i = 0; i < count; i++) if (!incoming[i]) pending.push(i);
  for (let i = 0; i < pending.length; i++) {
    const at = pending[i];
    for (const next of forward[at]) {
      if (next < 0) continue;
      rank[next] = Math.max(rank[next], rank[at] + 1);
      if (!--incoming[next]) pending.push(next);
    }
  }
  return rank;
}

function edgeCaption(edge: Edge) {
  return edge.maxVisits === undefined ? edge.label : `${edge.label}  max ${edge.maxVisits}`.trimStart();
}

function curve(start: Point, end: Point, labelX: number, y: number, width: number) {
  const side = Math.sign(end.x - start.x);
  const left = labelX - side * width / 2;
  const right = labelX + side * width / 2;
  const lead = side * Math.min(Math.abs(left - start.x), Math.abs(end.x - right)) / 2;
  return `M${start.x},${start.y} C${start.x + lead},${start.y} ${left - lead},${y} ${left},${y} H${right} C${right + lead},${y} ${end.x - lead},${end.y} ${end.x},${end.y}`;
}

function detour({start, end, railStart: a, railEnd: b, laneY: y}: Draft) {
  const ax = Math.sign(a - start.x), bx = Math.sign(b - a), cx = Math.sign(end.x - b);
  const ay = Math.sign(y - start.y), by = Math.sign(end.y - y);
  const r = Math.min(8, Math.abs(b - a) / 2);
  return `M${start.x},${start.y} H${a - ax * r} Q${a},${start.y} ${a},${start.y + ay * r} V${y - ay * r} Q${a},${y} ${a + bx * r},${y} H${b - bx * r} Q${b},${y} ${b},${y + by * r} V${end.y - by * r} Q${b},${end.y} ${b + cx * r},${end.y} H${end.x}`;
}

function drawRoute(draft: Draft, direct: boolean): Route {
  const {start, end, railStart, railEnd, laneY: labelY, labelWidth} = draft;
  const a = direct ? start.x : railStart, b = direct ? end.x : railEnd;
  const labelX = (a + b) / 2;
  const x = Math.min(start.x, end.x, a, b, labelX - labelWidth / 2);
  const y = Math.min(start.y, end.y, labelY - 11);
  const right = Math.max(start.x, end.x, a, b, labelX + labelWidth / 2);
  const bottom = Math.max(start.y, end.y, labelY + 11);
  return {...draft, direct, labelX, labelY, bounds: {x, y, width: right - x, height: bottom - y},
    path: direct ? curve(start, end, labelX, labelY, labelWidth) : detour(draft)};
}

function graphWithRoutes(nodes: Point[], edges: Route[]): GraphLayout {
  const incoming = lists<Route>(nodes.length), outgoing = lists<Route>(nodes.length);
  let left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
  function include(x: number, y: number, width: number, height: number) {
    left = Math.min(left, x); top = Math.min(top, y);
    right = Math.max(right, x + width); bottom = Math.max(bottom, y + height);
  }
  if (!nodes.length) include(0, 0, NODE_WIDTH, NODE_HEIGHT);
  for (const {x, y} of nodes) include(x, y, NODE_WIDTH, NODE_HEIGHT);
  for (const route of edges) {
    outgoing[route.from].push(route);
    incoming[route.to].push(route);
    const {x, y, width, height} = route.bounds;
    include(x, y, width, height);
  }
  return {nodes, edges, incoming, outgoing, bounds: {x: left, y: top, width: right - left, height: bottom - top}};
}

// Separate labels in a busy rank gap while moving them as little as possible
// away from the midpoint of their endpoints (pool adjacent violators).
function spaceLabels(links: Draft[]) {
  const midpoint = ({start, end}: Draft) => (start.y + end.y) / 2;
  links.sort((a, b) => midpoint(a) - midpoint(b) || a.index - b.index);
  const groups: {start: number; size: number; sum: number}[] = [];
  for (let i = 0; i < links.length; i++) {
    const group = {start: i, size: 1, sum: midpoint(links[i]) - i * LABEL_PITCH};
    while (groups.length) {
      const last = groups[groups.length - 1];
      if (last.sum / last.size <= group.sum / group.size) break;
      group.start = last.start;
      group.size += last.size;
      group.sum += last.sum;
      groups.pop();
    }
    groups.push(group);
  }
  for (const {start, size, sum} of groups) {
    for (let i = start; i < start + size; i++) links[i].laneY = sum / size + i * LABEL_PITCH;
  }
}

// Longer and returning links use separate outside tracks. Reuse a track
// once its previous link (including the caption) is out of the way.
function routeOutside(links: Draft[], baseline: number, direction: number) {
  links.sort((a, b) => Math.min(a.railStart, a.railEnd) - Math.min(b.railStart, b.railEnd));
  const rightEnds: number[] = [];
  for (const link of links) {
    const middle = (link.railStart + link.railEnd) / 2;
    const start = Math.min(link.railStart, link.railEnd, middle - link.labelWidth / 2);
    const end = Math.max(link.railStart, link.railEnd, middle + link.labelWidth / 2);
    let lane = 0;
    while (lane < rightEnds.length && start < rightEnds[lane] + 12) lane++;
    rightEnds[lane] = end;
    link.laneY = baseline + direction * (26 + lane * LABEL_PITCH);
  }
}

export function layoutJamGraph(nodes: readonly Pick<JamNode, 'id'>[], edges: readonly Edge[]): GraphLayout {
  const index = new Map<string, number>();
  nodes.forEach(({id}, i) => index.set(id, i));
  const links: Link[] = [];
  for (let i = 0; i < edges.length; i++) {
    const from = index.get(edges[i].from), to = index.get(edges[i].to);
    if (from !== undefined && to !== undefined) links.push({index: i, from, to});
  }
  const rank = ranks(nodes.length, links, edges);
  const rows: number[] = [];
  const placed = nodes.map((_, i): Point => {
    const layer = rank[i];
    const row = rows[layer] ?? 0;
    rows[layer] = row + 1;
    return {x: 0, y: row * ROW_PITCH};
  });
  const layers = rows.length;
  const leftPorts = lists<Draft>(nodes.length), rightPorts = lists<Draft>(nodes.length);
  const nearby = lists<Draft>(layers);
  const returns: Draft[] = [], bypasses: Draft[] = [];
  const labelWidths = new Float64Array(layers);
  const leftRails = new Uint32Array(layers), rightRails = new Uint32Array(layers);
  const drafts = links.map((link): Draft => {
    const from = rank[link.from], to = rank[link.to];
    const distance = to - from;
    const text = edgeCaption(edges[link.index]);
    const label = text.length > 23 ? `${text.slice(0, 22)}…` : text;
    const labelWidth = label ? Math.ceil(label.length * 7.25) + 12 : 0;
    const item: Draft = {...link, back: distance <= 0, text, label, labelWidth,
      start: {x: 0, y: 0}, end: {x: 0, y: 0}, railStart: 0, railEnd: 0, laneY: 0};
    // Cycle returns facing left enter the next card from the right. A loop
    // within a column wraps from the right side around to the left.
    if (distance < 0) {
      leftPorts[link.from].push(item);
      rightPorts[link.to].push(item);
      leftRails[from]++;
      rightRails[to]++;
    } else {
      rightPorts[link.from].push(item);
      leftPorts[link.to].push(item);
      if (distance !== 1) {
        rightRails[from]++;
        leftRails[to]++;
      }
    }
    if (distance === 1) nearby[from].push(item);
    else if (distance <= 0) returns.push(item);
    else bypasses.push(item);
    if (Math.abs(distance) === 1) {
      const gap = Math.min(from, to);
      labelWidths[gap] = Math.max(labelWidths[gap], labelWidth);
    }
    return item;
  });

  const column = new Float64Array(layers);
  for (let i = 1; i < layers; i++) {
    const rails = RAIL_PITCH * (rightRails[i - 1] + leftRails[i]);
    column[i] = column[i - 1] + Math.max(COLUMN_PITCH, NODE_WIDTH + labelWidths[i - 1] + RAIL_INSET * 2 + rails + 16);
  }
  leftRails.fill(0);
  rightRails.fill(0);
  let lowest = NODE_HEIGHT;
  for (let i = 0; i < placed.length; i++) {
    const node = placed[i];
    const layer = rank[i];
    node.x = column[layer];
    lowest = Math.max(lowest, node.y + NODE_HEIGHT);
    const other = (link: Draft) => placed[link.from === i ? link.to : link.from].y;
    for (const side of [-1, 1] as const) {
      const ports = side < 0 ? leftPorts[i] : rightPorts[i];
      const rail = side < 0 ? leftRails : rightRails;
      ports.sort((a, b) => other(a) - other(b) || a.index - b.index);
      const step = Math.min(11, (NODE_HEIGHT - 16) / Math.max(1, ports.length - 1));
      for (let j = 0; j < ports.length; j++) {
        const link = ports[j];
        const start = link.from === i && (link.to !== i || side > 0);
        const p = start ? link.start : link.end;
        p.x = node.x + (side > 0 ? NODE_WIDTH : 0);
        p.y = node.y + NODE_HEIGHT / 2 + (j - (ports.length - 1) / 2) * step;
        if (rank[link.to] - rank[link.from] !== 1) {
          const x = p.x + side * (RAIL_INSET + RAIL_PITCH * rail[layer]++);
          if (start) link.railStart = x;
          else link.railEnd = x;
        }
      }
    }
  }

  let top = 0, bottom = lowest;
  for (const group of nearby) {
    spaceLabels(group);
    for (const {laneY} of group) {
      top = Math.min(top, laneY - 11);
      bottom = Math.max(bottom, laneY + 11);
    }
  }
  routeOutside(returns, top, -1);
  routeOutside(bypasses, bottom, 1);

  return graphWithRoutes(placed, drafts.map(draft => drawRoute(draft, rank[draft.to] - rank[draft.from] === 1)));
}

// Move only incident routes. Reuse their port and label spacing from the
// automatic layout, but turn the ports around if the cards pass each other.
export function positionJamGraph(layout: GraphLayout, positionAt: (index: number) => Point | undefined): GraphLayout {
  const moved = layout.nodes.map((node, i) => {
    const position = positionAt(i);
    return position && (position.x !== node.x || position.y !== node.y) ? position : node;
  });
  if (moved.every((node, i) => node === layout.nodes[i])) return layout;
  return graphWithRoutes(moved, layout.edges.map(route => {
    const from = moved[route.from], to = moved[route.to];
    const beforeFrom = layout.nodes[route.from], beforeTo = layout.nodes[route.to];
    if (from === beforeFrom && to === beforeTo) return route;
    const facing = to.x > from.x ? 1 : -1;
    const gap = Math.abs(to.x - from.x) - NODE_WIDTH;
    const direct = route.direct && gap >= route.labelWidth + 16;
    const a = route.direct ? RAIL_INSET : Math.abs(route.railStart - route.start.x);
    const b = route.direct ? RAIL_INSET : Math.abs(route.railEnd - route.end.x);
    const side = direct || gap >= a + b + 16 ? facing : -facing;
    const dyA = from.y - beforeFrom.y, dyB = to.y - beforeTo.y;
    const start = {x: from.x + (side > 0 ? NODE_WIDTH : 0), y: route.start.y + dyA};
    const end = {x: to.x + (side > 0 ? 0 : NODE_WIDTH), y: route.end.y + dyB};
    let laneY = route.labelY + (dyA + dyB) / 2;
    if (!direct) {
      if (route.direct) {
        // A narrow horizontal gap cannot hold a label. Wrap above or below
        // the cards, retaining separation between parallel outcomes.
        const offset = route.labelY - (route.start.y + route.end.y) / 2;
        laneY = (offset < 0 ? Math.min(from.y, to.y) - 26 : Math.max(from.y, to.y) + NODE_HEIGHT + 26) + offset;
      } else if (route.back) {
        laneY = route.labelY + Math.min(from.y, to.y) - Math.min(beforeFrom.y, beforeTo.y);
      } else {
        laneY = route.labelY + Math.max(from.y, to.y) - Math.max(beforeFrom.y, beforeTo.y);
      }
    }
    return drawRoute({...route, start, end, laneY, railStart: start.x + side * a, railEnd: end.x - side * b}, direct);
  }));
}
