export const terminalEmphasis = {bold: 1, italic: 2, underline: 4, strike: 8} as const;

type TerminalSpan = {start: number; end: number; fg?: string; bg?: string; emphasis: number};
export interface TerminalOutput {
  text: string;
  spans?: readonly TerminalSpan[];
}

const basic = ['#000000', '#cd3131', '#0dbc79', '#e5e510', '#2472c8', '#bc3fbc', '#11a8cd', '#e5e5e5',
  '#666666', '#f14c4c', '#23d18b', '#f5f543', '#3b8eea', '#d670d6', '#29b8db', '#ffffff'];

function indexed(n: number) {
  if (n < 16) return `var(--omgui-term-${n}, ${basic[n]})`;
  if (n >= 232) {
    const grey = 8 + 10 * (n - 232);
    return `rgb(${grey} ${grey} ${grey})`;
  }
  const cube = n - 16;
  const intensity = (step: number) => step ? 55 + step * 40 : 0;
  return `rgb(${intensity(Math.floor(cube / 36))} ${intensity(Math.floor(cube / 6) % 6)} ${intensity(cube % 6)})`;
}

// Keep tabs and line feeds. CR, backspaces and cursor commands are not replayed.
const controls = /[\x00-\x08\x0b-\x1f\x7f-\x9f]/g;

function stringEnd(text: string, start: number, osc: boolean) {
  for (let i = start; i < text.length; i++) {
    const char = text.charCodeAt(i);
    if (char === 0x9c || char === 0x18 || char === 0x1a || osc && char === 0x07) return i + 1;
    if (char === 0x1b) return text[i + 1] === '\\' ? i + 2 : i;
  }
  return text.length;
}

/** Keep displayable text and SGR paint only, never replaying terminal controls. */
export function parseTerminalOutput(text: string): TerminalOutput {
  // Use indices in displayable text for both reveal animation and cropped output.
  let next = text.search(controls);
  if (next === -1) return {text};
  let fg: string | undefined;
  let bg: string | undefined;
  let emphasis = 0;
  let spans: TerminalSpan[] | undefined;
  let plain = '';
  function append(from: number, to: number) {
    if (from === to) return;
    const start = plain.length;
    plain += text.slice(from, to);
    if (!fg && !bg && !emphasis) return;
    const last = spans?.[spans.length - 1];
    if (last?.end === start && last.fg === fg && last.bg === bg && last.emphasis === emphasis) last.end = plain.length;
    else (spans ??= []).push({start, end: plain.length, fg, bg, emphasis});
  }
  function applySgr(parameters: string) {
    const codes = parameters.split(';');
    for (let i = 0; i < codes.length; i++) {
      const code = Number(codes[i]);
      if (code === 0) { fg = undefined; bg = undefined; emphasis = 0; }
      else if (code === 1) emphasis |= terminalEmphasis.bold;
      else if (code === 3) emphasis |= terminalEmphasis.italic;
      else if (code === 4) emphasis |= terminalEmphasis.underline;
      else if (code === 9) emphasis |= terminalEmphasis.strike;
      else if (code === 22) emphasis &= ~terminalEmphasis.bold;
      else if (code === 23) emphasis &= ~terminalEmphasis.italic;
      else if (code === 24) emphasis &= ~terminalEmphasis.underline;
      else if (code === 29) emphasis &= ~terminalEmphasis.strike;
      else if (code >= 30 && code <= 37) fg = indexed(code - 30);
      else if (code >= 40 && code <= 47) bg = indexed(code - 40);
      else if (code >= 90 && code <= 97) fg = indexed(code - 82);
      else if (code >= 100 && code <= 107) bg = indexed(code - 92);
      else if (code === 39) fg = undefined;
      else if (code === 49) bg = undefined;
      else if (code === 38 || code === 48 || code === 58) {
        const mode = codes[++i];
        let paint: string | undefined;
        if (mode === '5') {
          const n = Number(codes[++i] || NaN);
          if (n <= 255) paint = indexed(n);
        } else if (mode === '2') {
          const r = Number(codes[++i] || NaN), g = Number(codes[++i] || NaN), b = Number(codes[++i] || NaN);
          if (r <= 255 && g <= 255 && b <= 255) paint = `rgb(${r} ${g} ${b})`;
        }
        if (paint !== undefined) {
          if (code === 38) fg = paint;
          if (code === 48) bg = paint;
        }
      }
    }
  }

  // Jump over visible text instead of inspecting it character by character.
  let start = 0;
  while (next !== -1) {
    append(start, next);
    let end = next + 1;
    const esc = text.charCodeAt(next) === 0x1b;
    // ESC-prefixed controls and their single-byte C1 counterparts.
    const kind = esc ? text.charCodeAt(end) + 0x40 : text.charCodeAt(next);
    if (kind === 0x9b) {
      if (esc) end++;
      const parameters = end;
      while (text.charCodeAt(end) >= 0x30 && text.charCodeAt(end) <= 0x3f) end++;
      const parametersEnd = end;
      while (text.charCodeAt(end) >= 0x20 && text.charCodeAt(end) <= 0x2f) end++;
      const final = text.charCodeAt(end);
      if (final >= 0x40 && final <= 0x7e) {
        if (final === 0x6d && end === parametersEnd && end - parameters <= 128) {
          const sgr = text.slice(parameters, end);
          if (/^[\d;]*$/.test(sgr)) applySgr(sgr);
        }
        end++;
      }
    } else if (kind === 0x9d || kind === 0x90 || kind === 0x98 || kind === 0x9e || kind === 0x9f) {
      end = stringEnd(text, end + Number(esc), kind === 0x9d);
    } else if (esc) {
      while (text.charCodeAt(end) >= 0x20 && text.charCodeAt(end) <= 0x2f) end++;
      const final = text.charCodeAt(end);
      if (final >= 0x30 && final <= 0x7e) end++;
    }
    start = end;
    controls.lastIndex = end;
    next = controls.exec(text)?.index ?? -1;
  }
  append(start, text.length);
  return {text: plain, spans};
}

/** Legacy color runs for the terminal panels. */
export function terminalRuns(value: string) {
  const {text, spans} = parseTerminalOutput(value);
  if (!spans) return text;
  const runs: {text: string; fg?: string; bg?: string}[] = [];
  let start = 0;
  for (const span of spans) {
    if (span.start > start) runs.push({text: text.slice(start, span.start)});
    runs.push({text: text.slice(span.start, span.end), fg: span.fg, bg: span.bg});
    start = span.end;
  }
  if (start < text.length) runs.push({text: text.slice(start)});
  return runs;
}
