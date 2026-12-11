import {useLayoutEffect, useRef, useState, type SVGProps} from 'react';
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

// Decode the clipboard File directly: no network, filesystem or blob URL permission.
export function PastedImage({file, number, remove}: {file: File; number: number; remove: () => void}) {
  const preview = useRef<HTMLCanvasElement>(null);
  const [dimensions, setDimensions] = useState('');
  useLayoutEffect(() => {
    let active = true;
    // This row may now belong to another draft or file. Clear it before paint.
    const canvas = preview.current!;
    canvas.width = canvas.height = 1;
    setDimensions('');
    void createImageBitmap(file).then(bitmap => {
      try {
        if (!active) return;
        const scale = Math.min(1, 144 / bitmap.width, 76 / bitmap.height);
        canvas.width = Math.max(1, Math.round(bitmap.width * scale));
        canvas.height = Math.max(1, Math.round(bitmap.height * scale));
        canvas.getContext('2d')?.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
        setDimensions(`${bitmap.width} × ${bitmap.height}`);
      } finally {
        bitmap.close();
      }
    }, () => { if (active) setDimensions('Preview unavailable'); });
    return () => { active = false; };
  }, [file]);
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
