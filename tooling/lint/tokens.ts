export type Comment = (line: number, body: string, end?: number) => void;
export class LexError extends Error {}

export function lineOf(text: string, offset: number) {
  let line = 1, i = -1;
  while ((i = text.indexOf('\n', i + 1)) >= 0 && i < offset) line++;
  return line;
}

function stringEnd(text: string, start: number, quote: string, escapes: boolean, multiline: boolean) {
  let i = start + quote.length;
  while (i < text.length && (multiline || text[i] !== '\n')) {
    if (text.startsWith(quote, i)) return i + quote.length;
    i += escapes && text[i] === '\\' ? 2 : 1;
  }
  throw new LexError(`unterminated string on line ${lineOf(text, start)}`);
}

function blockEnd(text: string, start: number, nested: boolean, open: string, close: string) {
  let depth = 1, i = start + 2;
  while (i < text.length) {
    if (text.startsWith(close, i)) {
      if (!--depth) return i + 2;
      i += 2;
    } else if (nested && text.startsWith(open, i)) {
      depth++;
      i += 2;
    } else i++;
  }
  throw new LexError(`unterminated block comment on line ${lineOf(text, start)}`);
}

export type CodeToken = (value: string, offset: number) => void;

export function tokens(text: string, kind: 'rust' | 'go' | 'css' | 'toml' | 'lean' | 'tla', emit: Comment | undefined, code?: CodeToken) {
  const rust = kind === 'rust', toml = kind === 'toml', lean = kind === 'lean', tla = kind === 'tla';
  const line = tla ? '\\*' : lean ? '--' : '//';
  const open = tla ? '(*' : lean ? '/-' : '/*', close = tla ? '*)' : lean ? '-/' : '*/';
  const raw = lean ? /r(#*)"/y : /(?:b|c)?r(#*)"/y;
  const character = /'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^\\'\n])'/uy;
  const word = /[\p{L}\p{N}_]+/uy;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (toml ? c === '#' : kind !== 'css' && text.startsWith(line, i)) {
      const newline = text.indexOf('\n', i);
      const end = newline < 0 ? text.length : newline;
      emit?.(lineOf(text, i), text.slice(i, end));
      i = end;
    } else if (!toml && text.startsWith(open, i)) {
      const end = blockEnd(text, i, rust || lean || tla, open, close);
      emit?.(lineOf(text, i), text.slice(i, end), end);
      i = end;
    } else if (lean && c === '«') {
      const end = text.indexOf('»', i + 1);
      if (end < 0) throw new LexError(`unterminated identifier on line ${lineOf(text, i)}`);
      i = end + 1;
    } else if ((rust || lean) && c === "'") {
      character.lastIndex = i;
      i = character.test(text) ? character.lastIndex : i + 1;
    } else if (c === '"' || (!tla && c === "'")) {
      const triple = toml && text.startsWith(c.repeat(3), i);
      i = stringEnd(text, i, triple ? c.repeat(3) : c, !toml || c === '"', rust || lean || triple);
      if (triple) while (text[i] === c) i++;
    } else if (kind === 'go' && c === '`') {
      i = stringEnd(text, i, c, false, true);
    } else if (rust || lean) {
      raw.lastIndex = word.lastIndex = i;
      const match = (c === 'b' || c === 'c' || c === 'r') && raw.exec(text);
      if (match) {
        const close = '"' + match[1];
        const end = text.indexOf(close, raw.lastIndex);
        if (end < 0) throw new LexError(`unterminated raw string on line ${lineOf(text, i)}`);
        i = end + close.length;
      } else {
        const start = i;
        i = word.test(text) ? word.lastIndex : i + 1;
        if (code && !/\s/.test(c)) code(text.slice(start, i), start);
      }
    } else i++;
  }
}
