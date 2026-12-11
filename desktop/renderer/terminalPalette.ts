interface Run {text: string; fg?: string; bg?: string}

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

/** SGR paint only, never terminal commands or HTML; ordinary output stays a string. */
export function terminalRuns(text: string): string | Run[] {
  if (!text.includes('\x1b[')) return text;
  const runs: Run[] = [];
  let fg: string | undefined;
  let bg: string | undefined;
  let start = 0;
  for (const match of text.matchAll(/\x1b\[([\d;]{0,128})m/g)) {
    if (match.index > start) runs.push({text: text.slice(start, match.index), fg, bg});
    start = match.index + match[0].length;
    const codes = match[1].split(';').map(Number);
    for (let i = 0; i < codes.length; i++) {
      const code = codes[i];
      if (code === 0) { fg = undefined; bg = undefined; }
      else if (code >= 30 && code <= 37) fg = indexed(code - 30);
      else if (code >= 40 && code <= 47) bg = indexed(code - 40);
      else if (code >= 90 && code <= 97) fg = indexed(code - 82);
      else if (code >= 100 && code <= 107) bg = indexed(code - 92);
      else if (code === 39) fg = undefined;
      else if (code === 49) bg = undefined;
      else if (code === 38 || code === 48) {
        const mode = codes[++i];
        let paint: string | undefined;
        if (mode === 5) {
          const n = codes[++i];
          if (n <= 255) paint = indexed(n);
        } else if (mode === 2) {
          const r = codes[++i], g = codes[++i], b = codes[++i];
          if (r <= 255 && g <= 255 && b <= 255) paint = `rgb(${r} ${g} ${b})`;
        }
        if (paint !== undefined) {
          if (code === 38) fg = paint;
          else bg = paint;
        }
      }
    }
  }
  if (!start) return text;
  if (start < text.length) runs.push({text: text.slice(start), fg, bg});
  return runs;
}
