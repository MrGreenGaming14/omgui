import type {TranscriptActivity, TranscriptActivityPreview} from '../shared/api';

// These are presentation units, not model tokens. Keep whitespace attached
// to a visible token so indentation and newlines don't consume their own ticks.
const lexicalToken = /\s*(?:[\p{L}\p{M}\p{N}_]+|[^\s])?\s*/uy;
const maxAnimatedLength = 1_024;
const maxRevealSteps = 9;

export interface PreviewReveal {
  text: string;
  animate: boolean;
  end: number;
  steps?: readonly number[];
}

export function updatePreviewReveal(previous: PreviewReveal | undefined, text: string, animate: boolean): PreviewReveal {
  if (previous?.text === text && previous.animate === animate) return previous;
  const end = previous?.end ?? 0;
  const immediate = {text, animate, end: text.length};
  // Only append-only snapshots are typed out. Compare against the full prior
  // snapshot so a correction inside the unrevealed tail still takes effect now.
  if (!animate || end >= text.length || text.length - end > maxAnimatedLength
      || previous && !text.startsWith(previous.text)) return immediate;

  lexicalToken.lastIndex = end;
  const steps: number[] = [];
  while (lexicalToken.lastIndex < text.length && lexicalToken.test(text)) steps.push(lexicalToken.lastIndex);
  if (steps.length <= 1) return immediate;

  // Coalesce a burst into a bounded number of ticks, without cutting a token.
  if (steps.length > maxRevealSteps) {
    const remaining = steps.length - 1;
    for (let i = 1; i < maxRevealSteps; i++) steps[i] = steps[Math.ceil(i * remaining / (maxRevealSteps - 1))];
    steps.length = maxRevealSteps;
  }
  return {text, animate, end: steps[0], steps};
}

interface LineCounts {
  added?: number;
  removed?: number;
}

const hunkHeader = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/;
const numberedDiffRow = /^[ +\-] *\d+ /;

function diffCounts(lines: string[], allowBareDiff: boolean): LineCounts | undefined {
  let added = 0;
  let removed = 0;
  let hunk = false;
  let oldRemaining = 0;
  let newRemaining = 0;
  for (const line of lines) {
    const header = hunkHeader.exec(line);
    if (header) {
      hunk = true;
      oldRemaining = Number(header[1] ?? 1);
      newRemaining = Number(header[2] ?? 1);
    } else if (line[0] === '+' && newRemaining > 0) {
      added++;
      newRemaining--;
    } else if (line[0] === '-' && oldRemaining > 0) {
      removed++;
      oldRemaining--;
    } else if (line[0] === ' ' && oldRemaining > 0 && newRemaining > 0) {
      oldRemaining--;
      newRemaining--;
    }
  }
  if (hunk) return {added, removed};

  // OMP also renders diffs without unified headers. Numbered rows identify
  // this format even before both kinds of changes have streamed in.
  if (!allowBareDiff) return;
  let numbered = false;
  let bareMarker = false;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!line || line === '\\ No newline at end of file') continue;
    if (line.startsWith('--- ') && lines[i + 1]?.startsWith('+++ ')) return; // Headers without a hunk.
    numbered ||= numberedDiffRow.test(line);
    bareMarker ||= /^[+-]\S/.test(line);
    if (line[0] === '+') added++;
    else if (line[0] === '-') removed++;
    else if (line[0] !== ' ') return;
  }
  // Unnumbered snippets need a change marker, not just indented status text
  // or a list of status bullets.
  if (numbered || bareMarker || added > 0 && removed > 0) return {added, removed};
}

const patchFile = /^\*\*\* (Add|Update|Delete) File: \S/;
const anchorFile = /^\[.+#[\da-f]{4}\]$/i;
const rangeOperation = /^(CUT|PUT) (\d+)\.=(\d+)(?=[: ]|$)/;

function requestedPatchCounts(input: string): LineCounts | undefined {
  if (!input) return;
  const lines = input.split(/\r?\n/);
  let mode: 'patch' | 'anchor' | undefined;
  let added = 0;
  let removed = 0;
  let unknownAdded = false;
  let unknownRemoved = false;
  for (const line of lines) {
    if (line === '*** End Patch') break;
    const file = patchFile.exec(line);
    if (file) {
      mode = 'patch';
      unknownRemoved ||= file[1] === 'Delete';
    } else if (anchorFile.test(line)) {
      mode = 'anchor';
    } else if (mode && line[0] === '+') {
      added++;
    } else if (mode === 'patch' && line[0] === '-') {
      removed++;
    } else if (mode === 'anchor') {
      const range = rangeOperation.exec(line);
      if (range) removed += Math.max(0, Number(range[3]) - Number(range[2]) + 1);
      else if (/^(?:CUT|PUT) \d+\*(?=[: ]|$)|^REM$/.test(line)) unknownRemoved = true;
      if (/^PUT \S+ @/.test(line)) unknownAdded = true;
    }
  }
  return mode ? {added: unknownAdded ? undefined : added, removed: unknownRemoved ? undefined : removed}
    : diffCounts(lines, false);
}

export function filePreviewLineCounts({kind, input, output}: TranscriptActivityPreview, status: TranscriptActivity['status']):
  (LineCounts & {source: 'write' | 'request' | 'diff'}) | undefined {
  if (kind === 'command') return;
  if (kind === 'write') {
    if (!input) return;
    let added = input.endsWith('\n') ? 0 : 1;
    for (let i = input.indexOf('\n'); i !== -1; i = input.indexOf('\n', i + 1)) added++;
    return {added, source: 'write'};
  }
  if (status === 'error' || status === 'cancelled') return;
  // A streaming diff can be behind the request. Keep the requested counts
  // until execution finishes rather than summing two views of the same edit
  // or replacing a full patch with the first few lines of its output.
  const requested = status === 'done' ? undefined : requestedPatchCounts(input);
  if (requested?.added || requested?.removed) return {...requested, source: 'request'};
  const actual = output && diffCounts(output.split(/\r?\n/), true);
  if (actual) return {...actual, source: 'diff'};
  if (status === 'done') {
    const fallback = requestedPatchCounts(input);
    if (fallback?.added || fallback?.removed) return {...fallback, source: 'request'};
  }
}
