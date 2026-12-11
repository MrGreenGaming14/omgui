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
