import {useCallback, useEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {InspectedImage} from '../shared/localImage';
import {pngSize} from '../shared/png';
import {MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';

type ImageRequest = Promise<InspectedImage | null>;
type LoadImage = () => ImageRequest;
const mediaTypes = {PNG: 'image/png', JPEG: 'image/jpeg', WebP: 'image/webp'} as const;

function imageBlob({bytes, format}: InspectedImage) {
  if (bytes.byteLength > MAX_PROMPT_IMAGE_BYTES || !(bytes.buffer instanceof ArrayBuffer)) {
    throw new Error('Unavailable');
  }
  return new Blob([new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)], {type: mediaTypes[format]});
}

// Only user attachments can load automatically. Markdown paths still require a
// gesture, even when they refer to an image in the session's project.
type ChatImageProps = {name: string} & (
  | {file: File; session?: never; imageKey?: never}
  | {file?: never; session: string; imageKey: string}
);

export function ChatImage({name, file, session, imageKey}: ChatImageProps) {
  const load = useCallback<LoadImage>(async () => {
    const bytes = file ? new Uint8Array(await file.arrayBuffer()) : await window.omgui.sentImage(session, imageKey);
    const size = bytes && pngSize(bytes);
    return bytes && size ? {bytes, ...size, format: 'PNG'} : null;
  }, [file, session, imageKey]);
  return <ImageInspector label={`Open ${name.toLowerCase()}`} alt={name} load={load} preview />;
}

function Thumbnail({load, alt}: {load: LoadImage; alt: string}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const surface = canvas.current!;
    let generation = 0;
    async function draw(current: number) {
      const image = await load();
      if (generation !== current) return;
      if (!image) throw new Error('Unavailable');
      const scale = Math.min(1, 640 / image.width, 400 / image.height);
      const bitmap = await createImageBitmap(imageBlob(image), {
        resizeWidth: Math.max(1, Math.round(image.width * scale)),
        resizeHeight: Math.max(1, Math.round(image.height * scale)),
      });
      try {
        if (generation !== current) return;
        surface.width = bitmap.width;
        surface.height = bitmap.height;
        const context = surface.getContext('2d');
        if (!context) throw new Error('No canvas context');
        context.drawImage(bitmap, 0, 0);
        setFailed(false);
      } finally {
        bitmap.close();
      }
    }
    // A long transcript should retain only the pixels near the viewport.
    const observer = new IntersectionObserver(entries => {
      const current = ++generation;
      if (!entries[entries.length - 1].isIntersecting) {
        surface.width = surface.height = 0;
        return;
      }
      void draw(current).catch(() => { if (generation === current) setFailed(true); });
    });
    observer.observe(surface);
    return () => {
      generation++;
      observer.disconnect();
    };
  }, [load]);
  return <>
    <canvas ref={canvas} width={0} height={0} role="img" aria-label={alt} className="sent-image-preview" />
    <Text type="supporting" color="inherit">{failed ? `Image unavailable · Retry ${alt}` : alt}</Text>
  </>;
}

function Pixels({alt, request, retry, setUnavailable}: {
  alt: string; request: ImageRequest; retry: () => void; setUnavailable: (failed: boolean) => void;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [status, setStatus] = useState('Loading image…');
  useEffect(() => {
    let active = true;
    async function draw() {
      const image = await request;
      if (!active) return;
      if (!image) throw new Error('Unavailable');
      const {format, width, height} = image;
      const bitmap = await createImageBitmap(imageBlob(image));
      try {
        if (!active) return;
        const surface = canvas.current!;
        // JPEG and WebP metadata can rotate the pixels that Chromium paints.
        const straight = bitmap.width === width && bitmap.height === height;
        const rotated = format !== 'PNG' && bitmap.width === height && bitmap.height === width;
        if (!straight && !rotated) throw new Error('Invalid dimensions');
        surface.width = bitmap.width;
        surface.height = bitmap.height;
        const context = surface.getContext('2d');
        if (!context) throw new Error('No canvas context');
        context.drawImage(bitmap, 0, 0);
        setUnavailable(false);
        setStatus(`${bitmap.width} × ${bitmap.height} · ${format}`);
      } finally {
        bitmap.close();
      }
    }
    void draw().catch(() => {
      if (active) {
        setStatus(`Image unavailable: ${alt}`);
        setUnavailable(true);
      }
    });
    return () => { active = false; };
  }, [alt, request, setUnavailable]);
  return <VStack gap={2} hAlign="center">
    <canvas ref={canvas} width={0} height={0} role="img" aria-label={alt}
      style={{maxWidth: '100%', maxHeight: '60dvh', objectFit: 'contain'}} />
    <Text type="supporting" role="status">{status}</Text>
    {status.startsWith('Image unavailable:') && <Button label={`Retry ${alt}`} size="sm"
      onClick={() => { setStatus('Loading image…'); retry(); }} />}
  </VStack>;
}

export function ImageInspector({label, alt, load, preview = false}: {
  label: string; alt: string; load: LoadImage; preview?: boolean;
}) {
  const [request, setRequest] = useState<ImageRequest | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [unavailable, setUnavailable] = useState(false);
  const open = () => setRequest(load().catch(() => null));
  const close = (open: boolean) => { if (!open) setRequest(null); };
  return <>
    <Button ref={trigger} size="sm" variant="secondary" className={preview ? 'sent-image-trigger' : undefined}
      label={unavailable ? `Image unavailable · Retry ${alt}` : label} onClick={open}>
      {preview ? <Thumbnail load={load} alt={alt} /> : undefined}
    </Button>
    {request && trigger.current && createPortal(<Dialog aria-label={alt} isOpen onOpenChange={close} width="fit-content" maxHeight="85dvh">
      <VStack gap={3}>
        <DialogHeader title={alt} onOpenChange={close} />
        <Pixels alt={alt} request={request} retry={open} setUnavailable={setUnavailable} />
      </VStack>
    </Dialog>, trigger.current.ownerDocument.body)}
  </>;
}
