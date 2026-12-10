import {useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';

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
  return <HStack gap={2} vAlign="center" wrap="wrap">
    <canvas ref={preview} width={1} height={1} role="img" aria-label={`Pasted image ${number}`} />
    <Text type="supporting">Image #{number} · {dimensions || 'PNG'}</Text>
    <Button label={`Remove image ${number}`} size="sm" variant="secondary" onClick={remove} />
  </HStack>;
}
