import type {Transcript} from '../shared/api';

function sameCommands(before: Transcript['commands'], after: Transcript['commands']) {
  if (before === after) return true;
  if (!before || !after || before.length !== after.length) return false;
  return before.every(({name, description, aliases}, i) => {
    const other = after[i];
    return name === other.name && description === other.description && (aliases === other.aliases
      || (aliases !== undefined && other.aliases !== undefined && aliases.length === other.aliases.length
        && aliases.every((alias, j) => alias === other.aliases![j])));
  });
}

export function sameTranscript(previous: Transcript, next: Transcript) {
  const before = previous.todos;
  const after = next.todos;
  return previous.cwd === next.cwd && previous.branch === next.branch && previous.mode === next.mode && previous.working === next.working && previous.status === next.status
    && previous.disconnect === next.disconnect
    && sameCommands(previous.commands, next.commands)
    && (before?.length ?? 0) === (after?.length ?? 0)
    && (!before?.length || before.every(({id, text, state, phase}, index) => {
      const other = after![index];
      return id === other.id && text === other.text && state === other.state && phase === other.phase;
    }))
    && previous.composerActivity?.kind === next.composerActivity?.kind
    && previous.composerActivity?.detail === next.composerActivity?.detail
    && previous.messages.length === next.messages.length
    && previous.messages.every((message, index) => {
      const other = next.messages[index];
      const a = message.activity;
      const b = other.activity;
      return message.id === other.id && message.role === other.role && message.text === other.text
        && a?.kind === b?.kind && a?.label === b?.label && a?.status === b?.status && a?.durationMs === b?.durationMs
        && a?.preview?.kind === b?.preview?.kind && a?.preview?.input === b?.preview?.input
        && a?.preview?.path === b?.preview?.path
        && a?.preview?.output === b?.preview?.output && a?.preview?.startedAt === b?.preview?.startedAt
        && message.images?.length === other.images?.length
        && (!message.images || message.images.every((image, i) =>
          image.key === other.images![i].key && image.label === other.images![i].label))
        && message.files?.length === other.files?.length
        && (!message.files || message.files.every((file, i) => {
          const next = other.files![i];
          return file.name === next.name && file.kind === next.kind && file.bytes === next.bytes;
        }));
    })
    && JSON.stringify(previous.decisions) === JSON.stringify(next.decisions);
}

export function latestToolPreviewId(messages: Transcript['messages'], working: boolean) {
  let queuedCommand: string | undefined;
  for (let i = messages.length - 1; i >= 0; i--) {
    const {id, role, activity} = messages[i];
    if (role !== 'tool' || !activity?.preview) continue;
    const {status, preview} = activity;
    const queued = working && preview.kind === 'command' && (status === 'pending' || status === 'awaiting-approval');
    if (queuedCommand === undefined) {
      if (!queued) return id;
      queuedCommand = id;
    } else if (!queued && (status === 'pending' || status === 'running' || status === 'streaming')) {
      // A queued shell call must not hide output or file changes already streaming in a parallel call.
      return id;
    }
  }
  return queuedCommand;
}
