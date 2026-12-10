// Copyright (c) Meta Platforms, Inc. and affiliates.

import {memo, useId, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Markdown, type MarkdownComponents} from '@astryxdesign/core/Markdown';
import {Text} from '@astryxdesign/core/Text';

// Markdown renders raw HTML as text. Override the elements that would otherwise
// put a URL in the DOM; neither clicking nor rendering can use those destinations.
const markdownComponents: MarkdownComponents = {
  link: ({children}) => <>{children}</>,
  image: ({alt}) => <Text type="inherit">{alt ? `[Image: ${alt}]` : '[Image]'}</Text>,
};

const plainStyle = {whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
const outputStyle = {...plainStyle, maxHeight: '18rem', overflow: 'auto'} as const;
const maxPreviewLength = 1_200;
const maxPreviewLines = 12;

function previewEnd(text: string) {
  // Scan only the prefix, even for a very long line with no newline.
  const limit = Math.min(text.length, maxPreviewLength);
  let lines = 1;
  for (let i = 0; i < limit; i++) {
    if (text[i] === '\n' && ++lines > maxPreviewLines) return i;
  }
  if (limit === text.length) return limit;
  const last = text.charCodeAt(limit - 1);
  return last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit;
}

function Output({role, text}: {role: 'tool' | 'reasoning'; text: string}) {
  const id = useId();
  const [expanded, setExpanded] = useState(false);
  const end = previewEnd(text);
  const hasMore = end < text.length;
  const label = role === 'tool' ? 'tool output' : 'reasoning';

  return (
    <VStack gap={2} style={{minWidth: 0}}>
      <Text id={id} as="p" display="block" type={role === 'tool' ? 'code' : 'supporting'}
        tabIndex={expanded && hasMore ? 0 : undefined} style={outputStyle}>
        {hasMore && !expanded ? `${text.slice(0, end)}\n…` : text}
      </Text>
      {hasMore && (
        <Button size="sm" variant="ghost" label={`${expanded ? 'Show less' : 'Show full'} ${label}`}
          aria-expanded={expanded} aria-controls={id} onClick={() => setExpanded(open => !open)} />
      )}
    </VStack>
  );
}

export const MessageContent = memo(function MessageContent({role, text}: {role: string; text: string}) {
  if (role === 'assistant') {
    return <Markdown headingLevelStart={4} components={markdownComponents}>{text}</Markdown>;
  }
  if (role === 'tool' || role === 'reasoning') return <Output role={role} text={text} />;
  return <Text as="p" display="block" style={plainStyle}>{text}</Text>;
});
