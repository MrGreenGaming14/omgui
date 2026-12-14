import {useLayoutEffect, useRef, useState, type ReactNode, type SVGProps} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {imageColor} from './promptDraft';

function ImageGlyph(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round" {...props}>
    <rect x="3" y="3" width="18" height="18" rx="2" />
    <circle cx="8.5" cy="8.5" r="1.5" />
    <path d="m21 16-5-5-7 7" />
  </svg>;
}

const imageExtension = /\.(?:apng|avif|bmp|gif|heic|heif|ico|jfif|jpe?g|jxl|png|svg|tiff?|webp)$/i;

async function svgPreview(file: File, doc: Document) {
  // SVG is only loaded in image mode, where scripts and external resources are disabled.
  const source = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file.slice(0, file.size, 'image/svg+xml'));
  });
  const image = doc.createElement('img');
  image.src = source;
  await image.decode();
  return image;
}

function useImagePreview(file: File | undefined, svg = false) {
  const preview = useRef<HTMLCanvasElement>(null);
  const [dimensions, setDimensions] = useState('');
  useLayoutEffect(() => {
    if (!file) return;
    let active = true;
    // This row may now belong to another draft or file. Clear it before paint.
    const canvas = preview.current!;
    canvas.width = canvas.height = 1;
    setDimensions('');
    function paint(image: CanvasImageSource, width: number, height: number) {
      if (!active || !width || !height) return;
      const scale = Math.min(1, 144 / width, 76 / height);
      canvas.width = Math.max(1, Math.round(width * scale));
      canvas.height = Math.max(1, Math.round(height * scale));
      canvas.getContext('2d')?.drawImage(image, 0, 0, canvas.width, canvas.height);
      setDimensions(`${width} × ${height}`);
    }
    async function decode(file: File) {
      if (svg) {
        const image = await svgPreview(file, canvas.ownerDocument);
        paint(image, image.naturalWidth || 300, image.naturalHeight || 150);
      } else {
        // Decode the original file directly; no copy, network request, or blob URL.
        const bitmap = await createImageBitmap(file);
        try {
          paint(bitmap, bitmap.width, bitmap.height);
        } finally {
          bitmap.close();
        }
      }
    }
    void decode(file).catch(() => { if (active) setDimensions('Preview unavailable'); });
    return () => { active = false; };
  }, [file, svg]);
  return {preview, dimensions};
}

export function AttachedImagePreview({file, children}: {file: File; children: ReactNode}) {
  const candidate = imageExtension.test(file.name) || file.type.startsWith('image/');
  const svg = /\.svg$/i.test(file.name) || file.type === 'image/svg+xml';
  const {preview, dimensions} = useImagePreview(candidate ? file : undefined, svg);
  if (!candidate) return children;
  const ready = Boolean(dimensions) && dimensions !== 'Preview unavailable';
  return <VStack gap={1} hAlign="start" className="composer-image-file" data-preview={ready || undefined}>
    <canvas ref={preview} hidden={!ready} width={1} height={1} className="composer-image-preview"
      role="img" aria-label={`Preview of ${file.name}`} />
    {children}
  </VStack>;
}

export function PastedImage({file, number, remove}: {file: File; number: number; remove: () => void}) {
  const {preview, dimensions} = useImagePreview(file);
  return <VStack gap={1} padding={2} hAlign="center" className="composer-image" data-image-color={imageColor(number)} data-image-number={number}>
    <HStack gap={1} vAlign="center" className="composer-image-header">
      <HStack gap={1} vAlign="center">
        <Icon icon={ImageGlyph} color="inherit" size="sm" />
        <Text type="supporting" color="inherit" weight="semibold">#{number}</Text>
      </HStack>
      <Button label={`Remove image ${number}`} tooltip={`Remove image ${number}`} isIconOnly size="sm"
        variant="ghost" icon={<Icon icon="close" size="sm" />} onClick={remove} />
    </HStack>
    <canvas ref={preview} width={1} height={1} className="composer-image-preview" role="img" aria-label={`Pasted image ${number}`} />
    <Text type="supporting" color="inherit">{dimensions || 'PNG'}</Text>
  </VStack>;
}
