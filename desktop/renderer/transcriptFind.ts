const messageMarker = 'data-transcript-message';
const inlineText = '[data-transcript-text]';
const chrome = `button:not(${inlineText}), form, label, input, select, textarea, summary, details:not([open]),`
  + ` [role="button"]:not(${inlineText}), [role="status"], svg, canvas, img, .sent-files, .transcript-file-header, .transcript-command-clock`;

export function createTranscriptTextMatcher(query: string) {
  if (!query) return null;
  // Match against original text so case folding never moves UTF-16 offsets.
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'giu');
  return function matchRun<T extends {data: string}>(
    parts: readonly T[], add: (first: T, start: number, last: T, end: number) => void,
  ) {
    let text = '';
    for (const part of parts) text += part.data;

    let part = 0;
    let offset = 0;
    for (let match = pattern.exec(text); match; match = pattern.exec(text)) {
      while (match.index >= offset + parts[part].data.length) offset += parts[part++].data.length;
      const first = parts[part];
      const start = match.index - offset;
      const end = pattern.lastIndex;
      // An end on a part boundary belongs to the part the match consumed.
      while (end > offset + parts[part].data.length) offset += parts[part++].data.length;
      add(first, start, parts[part], end - offset);
    }
  };
}

export function findTranscriptMatches(scope: HTMLElement, query: string): Range[] {
  const matches: Range[] = [];
  const matchRun = createTranscriptTextMatcher(query);
  const doc = scope.ownerDocument;
  const view = doc.defaultView;
  if (!matchRun || !view) return matches;

  const parts: Text[] = [];
  function addMatch(first: Text, start: number, last: Text, end: number) {
    const range = doc.createRange();
    range.setStart(first, start);
    range.setEnd(last, end);
    matches.push(range);
  }
  function flush() {
    if (!parts.length) return;
    matchRun!(parts, addMatch);
    parts.length = 0;
  }

  function visit(element: Element, inMessage: boolean, inInlineText = false) {
    if (element.hasAttribute('hidden')) return;
    const {display, visibility, contentVisibility, opacity} = view!.getComputedStyle(element);
    if (display === 'none') return;
    if (visibility === 'hidden' || visibility === 'collapse' || contentVisibility === 'hidden' || opacity === '0'
      || element.matches('[aria-hidden="true"], [inert], details:not([open])')) {
      flush();
      return;
    }

    const isMessage = element.hasAttribute(messageMarker);
    const searchable = inMessage || isMessage;
    if (searchable && (element.localName === 'br' || element.matches(chrome))) {
      flush();
      return;
    }

    // The Link button can give its label a blockified box. The whole control
    // still reads as inline prose, so keep its text in the surrounding run.
    const inline = inInlineText || element.matches(inlineText);
    const boundary = isMessage || (inMessage && !inline && display !== 'contents' && !display.startsWith('inline'));
    if (boundary) flush();
    for (let child = element.firstChild; child; child = child.nextSibling) {
      if (child.nodeType === child.ELEMENT_NODE) visit(child as Element, searchable, inline);
      else if (searchable && child.nodeType === child.TEXT_NODE && (child as Text).length) parts.push(child as Text);
    }
    if (boundary) flush();
  }

  visit(scope, false);
  return matches;
}
