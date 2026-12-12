// Copyright (c) Meta Platforms, Inc. and affiliates.

const mathAttribute = 'data-transcript-math';
const mathSelector = `[${mathAttribute}]`;
const richTags: Readonly<Record<string, true>> = {
  b: true, blockquote: true, br: true, code: true, del: true, div: true, em: true,
  h1: true, h2: true, h3: true, h4: true, h5: true, h6: true, hr: true, i: true, li: true, ol: true,
  p: true, pre: true, s: true, span: true, strong: true, sub: true, sup: true,
  table: true, tbody: true, td: true, th: true, thead: true, tr: true, u: true, ul: true,
};

type Equation = {element: HTMLElement; source: string};

function mathAt(node: Node) {
  const element = node.nodeType === Node.ELEMENT_NODE ? node as Element : node.parentElement;
  return element?.closest<HTMLElement>(mathSelector);
}

function includesMath(range: Range) {
  const node = range.commonAncestorContainer;
  if (node.nodeType !== Node.ELEMENT_NODE && node.nodeType !== Node.DOCUMENT_NODE) return false;
  const root = node as Element | Document;
  for (const math of root.querySelectorAll(mathSelector)) {
    if (range.intersectsNode(math)) return true;
  }
  return false;
}

// Project selected text and safe formatting, never cloning live UI into the mirror.
function appendSelected(target: HTMLElement, selected: Node, range: Range, equations: Equation[]) {
  if (!range.intersectsNode(selected)) return;
  if (selected.nodeType === Node.TEXT_NODE) {
    const node = selected as Text;
    const start = node === range.startContainer ? range.startOffset : 0;
    const end = node === range.endContainer ? range.endOffset : node.length;
    target.append(node.data.slice(start, end));
    return;
  }
  if (selected.nodeType === Node.ELEMENT_NODE) {
    const node = selected as HTMLElement;
    if (node.namespaceURI !== 'http://www.w3.org/1999/xhtml') return;
    if (node.hidden || node.style.display === 'none' || node.matches('script, style, template, textarea, select')) return;
    const source = node.getAttribute(mathAttribute);
    if (source !== null) {
      const element = target.ownerDocument.createElement(source.startsWith('$$') ? 'p' : 'span');
      equations.push({element, source});
      target.append(element);
      return;
    }
    // Astryx uses div[role=paragraph]; a p gives innerText two line breaks.
    const tag = node.getAttribute('role') === 'paragraph' ? 'p' : node.localName;
    if (Object.hasOwn(richTags, tag)) {
      const element = target.ownerDocument.createElement(tag);
      if (node.style.whiteSpace) element.style.whiteSpace = node.style.whiteSpace;
      target.append(element);
      target = element;
    }
  } else if (selected.nodeType !== Node.DOCUMENT_NODE) {
    return;
  }
  for (const child of selected.childNodes) appendSelected(target, child, range, equations);
}

export function copyTranscriptMath(event: ClipboardEvent, document: Document) {
  if (event.defaultPrevented || !event.clipboardData) return;
  const target = event.target as HTMLElement | null;
  if (target?.nodeType === Node.ELEMENT_NODE && (target.isContentEditable || target.matches('input, textarea'))) return;
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed || !selection.rangeCount) return;
  const selected = selection.getRangeAt(0);
  const start = mathAt(selected.startContainer);
  const end = mathAt(selected.endContainer);
  if (!start && !end && !includesMath(selected)) return;

  // Range endpoints are in document order even for a backwards selection.
  const range = selected.cloneRange();
  if (start) range.setStartBefore(start);
  if (end) range.setEndAfter(end);
  const mirror = document.createElement('div');
  const equations: Equation[] = [];
  appendSelected(mirror, range.commonAncestorContainer, range, equations);
  if (!equations.length) return;

  // Let Chromium lay out the prose, then substitute the verbatim TeX so its
  // whitespace never goes through layout's whitespace normalization.
  let token = '\uE000';
  const prose = mirror.textContent ?? '';
  while (prose.includes(token)) token += '\uE001';
  equations.forEach(({element}, index) => { element.textContent = `${token}${index}\uE002`; });
  mirror.inert = true;
  mirror.style.cssText = 'all: initial; position: fixed; left: -10000px; top: 0; opacity: 0;';
  document.body.append(mirror);
  let text: string;
  try {
    text = mirror.innerText.replace(new RegExp(`${token}(\\d+)\uE002`, 'g'), (_, index) => equations[Number(index)].source);
  } finally {
    mirror.remove();
  }
  for (const {element, source} of equations) {
    element.style.whiteSpace = 'pre-wrap';
    element.textContent = source;
  }
  event.clipboardData.setData('text/plain', text);
  event.clipboardData.setData('text/html', mirror.innerHTML);
  event.preventDefault();
}
