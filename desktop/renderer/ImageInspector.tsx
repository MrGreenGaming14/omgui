import {useEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {InspectedImage} from '../shared/localImage';
import {MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';

type ImageRequest = Promise<InspectedImage | null>;
type LoadImage = () => ImageRequest;
const mediaTypes = {PNG: 'image/png', JPEG: 'image/jpeg', WebP: 'image/webp'} as const;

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
      const {bytes, format, width, height} = image;
      if (bytes.byteLength > MAX_PROMPT_IMAGE_BYTES || !(bytes.buffer instanceof ArrayBuffer)) {
        throw new Error('Unavailable');
      }
      const blob = new Blob([new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)], {type: mediaTypes[format]});
      const bitmap = await createImageBitmap(blob);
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

export function ImageInspector({label, alt, load}: {label: string; alt: string; load: LoadImage}) {
  // Start the byte request in the click handler, while the user gesture is active.
  const [request, setRequest] = useState<ImageRequest | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [unavailable, setUnavailable] = useState(false);
  const open = () => setRequest(load().catch(() => null));
  const close = (open: boolean) => { if (!open) setRequest(null); };
  return <>
    <Button ref={trigger} size="sm" variant="secondary" label={unavailable ? `Image unavailable · Retry ${alt}` : label} onClick={open} />
    {request && trigger.current && createPortal(<Dialog aria-label={alt} isOpen onOpenChange={close} width="fit-content" maxHeight="85dvh">
      <VStack gap={3}>
        <DialogHeader title={alt} onOpenChange={close} />
        <Pixels alt={alt} request={request} retry={open} setUnavailable={setUnavailable} />
      </VStack>
    </Dialog>, trigger.current.ownerDocument.body)}
  </>;
}
