import {Fragment, type ReactNode} from 'react';
import {Text} from '@astryxdesign/core/Text';
import {type TerminalOutput, terminalEmphasis} from './terminalPalette';

/** Render a visible-text slice, retaining SGR state established before its start. */
export function paintTerminalRange({text, spans}: TerminalOutput, start = 0, end = text.length): ReactNode {
  if (!spans || start >= end) return text.slice(start, end);
  let first = 0;
  let last = spans.length;
  while (first < last) {
    const middle = (first + last) >>> 1;
    if (spans[middle].end <= start) first = middle + 1;
    else last = middle;
  }
  if (first === spans.length || spans[first].start >= end) return text.slice(start, end);

  const parts = [];
  let offset = start;
  for (let i = first; i < spans.length; i++) {
    const {start: from, end: to, fg, bg, emphasis} = spans[i];
    if (from >= end) break;
    if (from > offset) parts.push(<Fragment key={offset}>{text.slice(offset, from)}</Fragment>);
    offset = Math.max(start, from);
    const underline = emphasis & terminalEmphasis.underline;
    const strike = emphasis & terminalEmphasis.strike;
    parts.push(<Text key={offset} type="inherit" color="inherit"
      weight={emphasis & terminalEmphasis.bold ? 'bold' : undefined}
      style={{color: fg, backgroundColor: bg, WebkitTextFillColor: fg ? 'currentColor' : undefined,
        fontStyle: emphasis & terminalEmphasis.italic ? 'italic' : undefined,
        textDecorationLine: underline && strike ? 'underline line-through'
          : underline ? 'underline' : strike ? 'line-through' : undefined}}>
      {text.slice(offset, Math.min(to, end))}
    </Text>);
    offset = to;
  }
  if (offset < end) parts.push(<Fragment key={offset}>{text.slice(offset, end)}</Fragment>);
  return parts;
}
