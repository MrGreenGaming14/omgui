import {client} from './client';
import type {MermaidPreviewProps} from './api';
// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useId, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CodeBlock} from '@astryxdesign/core/CodeBlock';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {isMermaidPreviewSource} from '../shared/wiring';
import type {MermaidPreview as MermaidPreviewResult} from '../shared/api';

type PreviewState = Exclude<MermaidPreviewResult, {status: 'ready'}>
  | {status: 'loading'} | {status: 'ready'; src: string};

const statusText = {
  loading: 'Rendering Mermaid diagram…',
  ready: 'Mermaid diagram ready.',
  'too-large': 'This Mermaid diagram exceeds the 8 KiB preview limit.',
  invalid: 'This Mermaid diagram is invalid or uses unsupported syntax.',
  failed: 'Could not render this Mermaid diagram.',
} satisfies Record<PreviewState['status'], string>;

export function MermaidPreview({source}: MermaidPreviewProps) {
  const id = useId();
  const revision = useRef(0);
  const [preview, setPreview] = useState<PreviewState>();
  const expanded = preview !== undefined;
  const ready = preview?.status === 'ready';

  async function togglePreview() {
    const attempt = ++revision.current;
    if (expanded) {
      setPreview(undefined);
      return;
    }
    if (!isMermaidPreviewSource(source)) {
      setPreview({status: 'too-large'});
      return;
    }
    setPreview({status: 'loading'});
    try {
      const result = await client().renderMermaidPreview(source);
      if (attempt !== revision.current) return;
      setPreview(result.status === 'ready'
        ? {status: 'ready', src: `data:image/svg+xml,${encodeURIComponent(result.svg)}`}
        : result);
    } catch {
      if (attempt === revision.current) setPreview({status: 'failed'});
    }
  }

  return (
    <VStack gap={2} maxWidth="100%" style={{minWidth: 0}}>
      <CodeBlock code={source} language="mermaid" hasLineNumbers isWrapped isCollapsible endContent={
        <Button size="sm" variant="ghost" label={expanded ? 'Hide diagram' : 'Preview diagram'}
          aria-expanded={expanded} aria-controls={id} onClick={() => { void togglePreview(); }} />
      } />
      <VStack id={id} role="group" aria-label="Mermaid diagram preview" hidden={!expanded} gap={2} hAlign="start"
        isScrollable={ready} tabIndex={ready ? 0 : undefined}
        style={expanded ? {contain: 'inline-size'} : {display: 'none'}}>
        {preview && <Text type="supporting" role="status">{statusText[preview.status]}</Text>}
        {ready && <img src={preview.src} alt="Mermaid diagram"
          style={{display: 'block', maxWidth: 'none', height: 'auto', zoom: 'var(--omgui-chat-preview-scale, 1)'}}
          onError={() => setPreview(current => current === preview ? {status: 'failed'} : current)} />}
      </VStack>
    </VStack>
  );
}
