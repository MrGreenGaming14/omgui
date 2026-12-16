export type Comment = (line: number, body: string) => void;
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

function blockEnd(text: string, start: number, nested: boolean) {
  let depth = 1, i = start + 2;
  while (i < text.length) {
    if (text.startsWith('*/', i)) {
      if (!--depth) return i + 2;
      i += 2;
    } else if (nested && text.startsWith('/*', i)) {
      depth++;
      i += 2;
    } else i++;
  }
  throw new LexError(`unterminated block comment on line ${lineOf(text, start)}`);
}

export function tokens(text: string, kind: 'rust' | 'go' | 'css' | 'toml', emit: Comment) {
  const rust = kind === 'rust', toml = kind === 'toml';
  const raw = /(?:b|c)?r(#*)"/y;
  const character = /'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^\\'\n])'/uy;
  const word = /[\p{L}\p{N}_]+/uy;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (toml ? c === '#' : kind !== 'css' && text.startsWith('//', i)) {
      const newline = text.indexOf('\n', i);
      const end = newline < 0 ? text.length : newline;
      emit(lineOf(text, i), text.slice(i, end));
      i = end;
    } else if (!toml && text.startsWith('/*', i)) {
      const end = blockEnd(text, i, rust);
      emit(lineOf(text, i), text.slice(i, end));
      i = end;
    } else if (rust && c === "'") {
      character.lastIndex = i;
      i = character.test(text) ? character.lastIndex : i + 1;
    } else if (c === '"' || c === "'") {
      const triple = toml && text.startsWith(c.repeat(3), i);
      i = stringEnd(text, i, triple ? c.repeat(3) : c, !toml || c === '"', rust || triple);
      if (triple) while (text[i] === c) i++;
    } else if (kind === 'go' && c === '`') {
      i = stringEnd(text, i, c, false, true);
    } else if (rust) {
      raw.lastIndex = word.lastIndex = i;
      const match = (c === 'b' || c === 'c' || c === 'r') && raw.exec(text);
      if (match) {
        const close = '"' + match[1];
        const end = text.indexOf(close, raw.lastIndex);
        if (end < 0) throw new LexError(`unterminated raw string on line ${lineOf(text, i)}`);
        i = end + close.length;
      } else i = word.test(text) ? word.lastIndex : i + 1;
    } else i++;
  }
}
