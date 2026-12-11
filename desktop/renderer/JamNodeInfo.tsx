import {Fragment, memo} from 'react';
import {Text} from '@astryxdesign/core/Text';
import type {JamIncident, JamNode} from '../shared/jam';

// This is a display string, not shell source. The inspector also shows argv
// boundaries verbatim: one argument containing spaces is not two arguments.
function command(argv: string[] | null, shell: string | null) {
  return shell ?? argv?.map(arg => /^[\w./:@%+=,-]+$/u.test(arg) ? arg : JSON.stringify(arg)).join(' ') ?? '';
}

function identity(node: JamNode) {
  const spec = node.runtime ?? node.definition;
  if (!spec) return 'Definition unavailable';
  if (spec.kind === 'agent') return `Agent · ${spec.agent ?? 'Default agent'} · ${spec.harness ?? 'omp'}`;
  if (spec.kind === 'graph') return `Subgraph · ${spec.graph}`;
  const configured = node.definition?.kind === 'program' ? node.definition : undefined;
  return spec.shell != null || configured?.shell != null ? 'Program · Shell command'
    : `Program · ${spec.argv?.[0] ?? configured?.argv?.[0] ?? 'Recorded command'}`;
}

export const NodePreview = memo(function NodePreview({node}: {node: JamNode}) {
  const spec = node.runtime ?? node.definition;
  const configured = node.definition;
  const purpose = spec?.kind === 'program'
    ? command(spec.argv, spec.shell) || (node.runtime?.kind === 'program' && node.runtime.command)
      || (configured?.kind === 'program' && command(configured.argv, configured.shell))
    : configured?.description || (spec?.kind === 'agent' ? spec.prompt : undefined);
  return <>
    <Text type="inherit" color="inherit" className="jam-node-identity">{identity(node)}</Text>
    {purpose && <Text type="inherit" color="inherit" className="jam-node-purpose">{purpose}</Text>}
  </>;
});

export function NodeDefinition({node}: {node: JamNode}) {
  const def = node.definition, live = node.runtime;
  const rows: {label: string; value: string; code?: boolean}[] = [];
  function add(label: string, value: string | null | undefined, code = false) {
    if (value) rows.push({label, value, code});
  }
  add('Description', def?.description);
  const spec = live ?? def;
  if (spec?.kind === 'agent') {
    add('Agent', spec.agent ?? 'Default agent (no named agent definition)');
    add('Harness', spec.harness ?? 'omp (default)');
    if (def?.kind === 'agent' && live?.kind === 'agent' && live.prompt !== def.prompt) add('Configured prompt', def.prompt);
    add(live?.kind === 'agent' ? 'Launch prompt' : 'Prompt', spec.prompt);
  } else if (spec?.kind === 'program') {
    const program = def?.kind === 'program' ? def : undefined;
    if (program?.argv) {
      add('Executable', program.argv[0], true);
      add('Argument vector', JSON.stringify(program.argv), true);
    } else if (program?.shell != null) add('Shell command', program.shell, true);
    if (live?.kind === 'program') {
      if (live.argv && JSON.stringify(live.argv) !== JSON.stringify(program?.argv)) add('Resolved argument vector', JSON.stringify(live.argv), true);
      if (live.shell !== program?.shell) add('Resolved shell command', live.shell, true);
      add(live.commandState === 'pending' ? 'Pending command' : live.commandState === 'dispatched' ? 'Dispatched command' : 'Recorded command', live.command, true);
    }
  } else if (spec?.kind === 'graph') add('Referenced graph', spec.graph, true);
  return <section className="jam-node-definition" aria-label="Node definition">
    <h4>{identity(node)}</h4>
    {!def && <p>No definition remains in this saved graph.</p>}
    {rows.length > 0 && <dl>{rows.map(({label, value, code}) => <Fragment key={label}>
      <dt>{label}</dt><dd>{code ? <code>{value}</code> : value}</dd>
    </Fragment>)}</dl>}
  </section>;
}

export function NodeIncidents({path, incidents}: {path: string; incidents: JamIncident[]}) {
  const matching = incidents.filter(incident => incident.path === path);
  if (!matching.length) return null;
  return <section className="jam-node-definition" aria-label="Execution incidents">
    <h4>Execution incidents</h4>
    <dl>{matching.map(({id, kind, detail, resolved}) => <Fragment key={id}>
      <dt data-state={resolved === null ? 'faulted' : undefined}>
        <Text type="inherit" color="inherit" className="jam-graph-state">#{id} · {kind.replaceAll('_', ' ')} · {resolved ?? 'Awaiting resolution'}</Text>
      </dt>
      <dd>{detail}</dd>
    </Fragment>)}</dl>
  </section>;
}
