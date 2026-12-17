import type {Comment} from './tokens.ts';
import {LexError, lineOf} from './tokens.ts';

export function shell(text: string, emit: Comment) {
  const heredoc = /<<(-?)[ \t]*(["']?)([A-Za-z_]\w*)\2/y;
  const pending: {end: string; tabs: boolean}[] = [];
  function bodies(i: number) {
    for (const {end, tabs} of pending) {
      while (i < text.length) {
        const newline = text.indexOf('\n', i);
        const stop = newline < 0 ? text.length : newline;
        const line = text.slice(i, stop);
        i = stop + 1;
        if ((tabs ? line.replace(/^\t+/, '') : line) === end) break;
      }
    }
    pending.length = 0;
    return i;
  }

  function region(start: number, end = '', ansi = false): number {
    const command = !end || end === ')';
    let depth = 0, word = true, i = start;
    while (i < text.length) {
      const c = text[i];
      if (end && depth === 0 && text.startsWith(end, i)) return i + end.length;
      if (c === '\\' && (end !== "'" || ansi)) {
        i += 2;
      } else if (end === "'" || end === '`') {
        i++;
      } else if (command && c === '\n') {
        i = bodies(i + 1);
        word = true;
        continue;
      } else if (command && word && c === '#') {
        const newline = text.indexOf('\n', i);
        const stop = newline < 0 ? text.length : newline;
        emit(lineOf(text, i), text.slice(i, stop));
        i = stop;
      } else if (c === '$') {
        if (text.startsWith('$((', i)) i = region(i + 3, '))');
        else if (text.startsWith('$(', i)) i = region(i + 2, ')');
        else if (text.startsWith('${', i)) i = region(i + 2, '}');
        else if (text.startsWith("$'", i) && end !== '"') i = region(i + 2, "'", true);
        else i += text[i + 1] === '#' ? 2 : 1;
      } else if (c === '`' || (end !== '"' && (c === "'" || c === '"'))) {
        i = region(i + 1, c);
      } else {
        if (command && c === '<') {
          heredoc.lastIndex = i;
          const match = heredoc.exec(text);
          if (match) {
            pending.push({end: match[3], tabs: match[1] === '-'});
            i = heredoc.lastIndex;
            word = false;
            continue;
          }
        }
        if (end.startsWith(')')) depth += Number(c === '(') - Number(c === ')');
        word = ' \t;&|()'.includes(c);
        i++;
        continue;
      }
      word = false;
    }
    if (end) throw new LexError(`missing ${end} on line ${lineOf(text, start)}`);
    return i;
  }
  region(0);
}

function yamlCode(line: string, indent: number) {
  let quote = '', valueStart = true;
  for (let i = indent; i < line.length; i++) {
    const c = line[i];
    if (quote) {
      if ((quote === '"' && c === '\\') || (quote === "'" && c === "'" && line[i + 1] === "'")) i++;
      else if (c === quote) quote = '';
    } else if (valueStart && (c === "'" || c === '"')) {
      quote = c;
    } else if (c === '#' && (i === indent || /[ \t]/.test(line[i - 1]))) {
      return line.slice(0, i);
    } else if (c !== ' ' && c !== '\t') {
      valueStart = '[{,'.includes(c) || (':-'.includes(c) && /[ \t]/.test(line[i + 1] ?? ' '));
    }
  }
  return line;
}

export function yaml(text: string, emit: Comment) {
  const lines = text.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const indent = line.search(/[^ ]/);
    if (indent < 0) continue;
    const code = yamlCode(line, indent);
    if (line.length > code.length) emit(i + 1, line.slice(code.length));
    if (!/(?:^|[:\-][ \t]|^-[ \t]*)[|>][+\-]?[1-9]?[ \t]*$/.test(code)) continue;
    const start = i + 1;
    let width = Infinity;
    while (i + 1 < lines.length) {
      const next = lines[i + 1].search(/\S/);
      if (next >= 0 && next <= indent) break;
      if (next >= 0) width = Math.min(width, next);
      i++;
    }
    if (Number.isFinite(width) && /^(?:-[ \t]+)?run:[ \t]/.test(line.slice(indent))) {
      const script = lines.slice(start, i + 1).map(s => s.slice(width)).join('\n');
      shell(script, (number, body) => emit(start + number, body));
    }
  }
}
