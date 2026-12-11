import {useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type CSSProperties, type ReactNode, type RefObject} from 'react';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {imageColor, imageNumber, imageTokenSource} from './promptDraft';
import './composerKeywords.css';

// Hue and lightness endpoints from the Rust composer highlighter.
const keywordColors = {
  ultrathink: [0, 330],
  chillax: [180, 235, 62, 45],
  orchestrate: [150, 280],
  workflowz: [30, 150],
  jevify: [300, 420],
  jammin: [20, 320],
} as const;
const joins = String.raw`\p{Alphabetic}\p{Number}_`;
const mentionSource = String.raw`(?<!\P{White_Space})(@(?:"[^"\n]*"|(?!")[^\p{White_Space}]+))`;
const highlightPattern = new RegExp(
  String.raw`(?<![${joins}./\\-])(?<!::)(?:${Object.keys(keywordColors).join('|')})(?![${joins}/\\(-]|\.[${joins}-])|${imageTokenSource}|${mentionSource}`, 'gu',
);
const commandPattern = /^\/[\p{Alphabetic}\p{Number}_.:-]+/u;

function highlight(text: string) {
  const candidates = text.matchAll(highlightPattern);
  let candidate = candidates.next();
  if (candidate.done) return null;

  const commandEnd = commandPattern.exec(text)?.[0].length ?? 0;
  let parts: ReactNode[] | undefined;
  let plainStart = 0;
  for (; !candidate.done; candidate = candidates.next()) {
    const start = candidate.value.index!;
    if (candidate.value[1] !== undefined) {
      const number = imageNumber(candidate.value[1]);
      if (number === undefined) continue;
      const token = candidate.value[0];
      (parts ??= []).push(text.slice(plainStart, start),
        <mark key={start} className="composer-image-token" data-image-color={imageColor(number)} data-image-number={number}>
          {token}
        </mark>);
      plainStart = start + token.length;
      continue;
    }
    if (candidate.value[2] !== undefined) {
      const mention = candidate.value[2];
      (parts ??= []).push(text.slice(plainStart, start), <mark key={start} className="composer-mention">{mention}</mark>);
      plainStart = start + mention.length;
      continue;
    }
    if (start < commandEnd) continue;

    const word = candidate.value[0] as keyof typeof keywordColors;
    const [hue, hueEnd, light = 62, lightEnd = 62] = keywordColors[word];
    const palette = {
      '--composer-ink-hue': hue,
      '--composer-ink-hue-range': hueEnd - hue,
      '--composer-ink-light': light,
      '--composer-ink-light-range': lightEnd - light,
    } as CSSProperties;
    (parts ??= []).push(text.slice(plainStart, start),
      <mark key={start} className="composer-keyword" data-keyword={word} style={palette}>
        {Array.from(word, (letter, i) => <b key={i} style={{'--composer-ink-offset': i / word.length} as CSSProperties}>{letter}</b>)}
      </mark>);
    plainStart = start + word.length;
  }
  if (!parts) return null;
  parts.push(text.slice(plainStart));
  // A textarea reserves a line for its caret after the last newline.
  if (text.endsWith('\n')) parts.push('\u200b');
  return parts;
}

function syncScroll(input: HTMLTextAreaElement, mirror: HTMLParagraphElement | null) {
  if (!mirror) return;
  mirror.scrollTop = input.scrollTop;
  mirror.scrollLeft = input.scrollLeft;
}

type ComposerTextareaProps = Omit<ComponentProps<'textarea'>, 'ref' | 'value'> & {
  ref: RefObject<HTMLTextAreaElement | null>;
  value: string;
};

export function ComposerTextarea({ref, value, onScroll, onCompositionStart, onCompositionEnd, onBlur, ...props}: ComposerTextareaProps) {
  const mirrorRef = useRef<HTMLParagraphElement>(null);
  const [composing, setComposing] = useState(false);
  const parts = useMemo(() => composing ? null : highlight(value.replace(/\r\n?/g, '\n')), [composing, value]);
  const hasHighlights = parts !== null;

  useLayoutEffect(() => {
    const input = ref.current;
    const mirror = mirrorRef.current;
    if (!input || !mirror) return;
    const parent = mirror.parentElement!;
    // The content box also changes when a native scrollbar appears. Measure
    // after layout, not after each edit to the text painted in the mirror.
    const resize = new ResizeObserver(() => {
      const top = input.offsetTop + input.clientTop;
      const left = input.offsetLeft + input.clientLeft;
      const right = parent.clientWidth - left - input.clientWidth;
      const bottom = parent.clientHeight - top - input.clientHeight;
      const {scrollTop, scrollLeft} = input;
      mirror.style.inset = `${top}px ${right}px ${bottom}px ${left}px`;
      mirror.scrollTop = scrollTop;
      mirror.scrollLeft = scrollLeft;
    });
    resize.observe(input);
    return () => resize.disconnect();
  }, [hasHighlights, ref]);

  return <VStack gap={0} className="composer-keyword-field" data-highlights={hasHighlights || undefined}>
    {parts && <Text as="p" type="inherit" display="block" ref={mirrorRef}
      className="composer-keyword-mirror" aria-hidden="true" inert>{parts}</Text>}
    {/* Keep native selection, composition and image insertion/undo in one editor. */}
    <textarea {...props} ref={ref} value={value}
      onScroll={event => {
        syncScroll(event.currentTarget, mirrorRef.current);
        onScroll?.(event);
      }}
      onCompositionStart={event => {
        setComposing(true);
        onCompositionStart?.(event);
      }}
      onCompositionEnd={event => {
        setComposing(false);
        onCompositionEnd?.(event);
      }}
      onBlur={event => {
        setComposing(false);
        onBlur?.(event);
      }} />
  </VStack>;
}
