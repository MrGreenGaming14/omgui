import './surfacePreview.css';
import {
  useEffect,
  useRef,
  useState,
  type ComponentType,
  type CSSProperties,
  type JSX,
  type SVGProps,
} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {Text} from '@astryxdesign/core/Text';
import type {SurfacePreview} from '../shared/surfaces';

type SurfaceKind = 'image' | 'document' | 'browser' | 'desktop' | 'surface';

const DEFAULT_RATIO = 16 / 10;
const MIN_RATIO = 0.75;
const MAX_RATIO = 2.4;

function ImageKindIcon(props: SVGProps<SVGSVGElement>): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <rect width="18" height="18" x="3" y="3" rx="2" />
      <circle cx="9" cy="9" r="2" />
      <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" />
    </svg>
  );
}

function DocumentKindIcon(props: SVGProps<SVGSVGElement>): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" />
      <path d="M14 2v4a2 2 0 0 0 2 2h4" />
      <path d="M10 9H8" />
      <path d="M16 13H8" />
      <path d="M16 17H8" />
    </svg>
  );
}

function BrowserKindIcon(props: SVGProps<SVGSVGElement>): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <circle cx="12" cy="12" r="10" />
      <path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" />
      <path d="M2 12h20" />
    </svg>
  );
}

function DesktopKindIcon(props: SVGProps<SVGSVGElement>): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <rect width="20" height="14" x="2" y="3" rx="2" />
      <path d="M8 21h8" />
      <path d="M12 17v4" />
    </svg>
  );
}

function SurfaceKindIcon(props: SVGProps<SVGSVGElement>): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" {...props}>
      <rect width="7" height="18" x="3" y="3" rx="1" />
      <rect width="7" height="7" x="14" y="3" rx="1" />
      <rect width="7" height="7" x="14" y="14" rx="1" />
    </svg>
  );
}

const KIND_ICONS: Record<SurfaceKind, ComponentType<SVGProps<SVGSVGElement>>> = {
  image: ImageKindIcon,
  document: DocumentKindIcon,
  browser: BrowserKindIcon,
  desktop: DesktopKindIcon,
  surface: SurfaceKindIcon,
};

function formatMeta(preview: SurfacePreview): string | null {
  if (preview.pages > 0) {
    return `${preview.pages} ${preview.pages === 1 ? 'page' : 'pages'}`;
  }
  if (preview.width > 0 && preview.height > 0) {
    return `${preview.width} × ${preview.height}`;
  }
  return null;
}

export function SurfacePreviewCard({
  name,
  description,
  kind,
  preview,
  active,
  busy,
  onOpen,
}: {
  name: string;
  description?: string;
  kind: 'image' | 'document' | 'browser' | 'desktop' | 'surface';
  preview: SurfacePreview | null | undefined;
  active: boolean;
  busy: boolean;
  onOpen: () => void;
}): JSX.Element {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [failedPreview, setFailedPreview] = useState<SurfacePreview | null>(null);

  const decodeFailed = preview != null && failedPreview === preview;
  const state = preview === undefined ? 'loading' : preview === null || decodeFailed ? 'unavailable' : 'ready';

  useEffect(() => {
    if (!preview || decodeFailed) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    let cancelled = false;

    void (async () => {
      let bitmap: ImageBitmap | null = null;
      try {
        const {data} = preview;
        const bytes = new Uint8Array(data.buffer as ArrayBuffer, data.byteOffset, data.byteLength);
        bitmap = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
        if (cancelled) return;
        const ctx = canvas.getContext('2d');
        if (!ctx) {
          setFailedPreview(preview);
          return;
        }
        canvas.width = bitmap.width;
        canvas.height = bitmap.height;
        ctx.clearRect(0, 0, bitmap.width, bitmap.height);
        ctx.drawImage(bitmap, 0, 0);
      } catch {
        if (!cancelled) setFailedPreview(preview);
      } finally {
        bitmap?.close();
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [preview, decodeFailed]);

  const KindIcon = KIND_ICONS[kind];
  const showDescription = Boolean(description && description !== name);
  const accessibleLabel = showDescription ? `Open ${name} — ${description}` : `Open ${name}`;
  const metaText = state === 'ready' && preview
    ? kind === 'image' ? `${preview.width} × ${preview.height}` : formatMeta(preview) : null;
  const isLive = state === 'ready' && preview != null && (kind === 'browser' || kind === 'desktop') && preview.uri !== null;
  const pageBadge = state === 'ready' && preview != null && preview.pages > 1 ? `${preview.pages} pages` : null;

  const ratio =
    preview && preview.width > 0 && preview.height > 0
      ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, preview.width / preview.height))
      : DEFAULT_RATIO;
  const bodyStyle = {'--surface-preview-ratio': String(ratio)} as CSSProperties;

  return (
    <Button
      variant="ghost"
      className="surface-preview-card"
      label={accessibleLabel}
      onClick={onOpen}
      aria-disabled={busy || undefined}
      data-kind={kind}
      data-active={active ? 'true' : 'false'}
      data-busy={busy ? 'true' : 'false'}
      data-state={state}
    >
      <span className="surface-preview-body" style={bodyStyle}>
        {state !== 'unavailable' && (
          <span className="surface-preview-frame">
            {state === 'ready' && <canvas ref={canvasRef} className="surface-preview-canvas" aria-hidden="true" />}
            {isLive ? (
              <span className="surface-preview-badge" data-badge="live">
                <span className="surface-preview-live-dot" aria-hidden="true" />
                Live
              </span>
            ) : pageBadge ? (
              <span className="surface-preview-badge" data-badge="pages">
                {pageBadge}
              </span>
            ) : null}
          </span>
        )}
        <span className="surface-preview-caption">
          <span className="surface-preview-icon" aria-hidden="true">
            <Icon icon={KindIcon} color="secondary" />
          </span>
          <span className="surface-preview-text">
            <span className="surface-preview-headline">
              <span className="surface-preview-name">{name}</span>
              {metaText && (
                <span className="surface-preview-meta">
                  <Text as="span" type="supporting" color="secondary">
                    {metaText}
                  </Text>
                </span>
              )}
            </span>
            {showDescription && (
              <span className="surface-preview-description" title={description}>
                <Text as="span" type="supporting" color="secondary">
                  {description}
                </Text>
              </span>
            )}
          </span>
          <span className="surface-preview-open">
            <span className="surface-preview-open-label">
              <Text as="span" type="supporting" color="secondary">
                Open in Surfaces
              </Text>
            </span>
            <Icon icon="externalLink" size="xsm" color="secondary" />
          </span>
        </span>
      </span>
    </Button>
  );
}
