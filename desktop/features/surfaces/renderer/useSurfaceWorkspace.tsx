import {useEffect, useMemo, useState, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {SurfacesTile} from './SurfacesTile';

export function useSurfaceWorkspace(id: string | null, selection: RefObject<string | null>,
  workbench: RefObject<{revealTile(tile: 'surfaces', beside: 'chat'): boolean} | null>) {
  const [surfaceRequest, setSurfaceRequest] = useState<{session: string; uri: string; overlay: boolean}>();
  const [visibleSurface, setVisibleSurface] = useState<string | null>(null);
  const request = surfaceRequest?.session === id ? surfaceRequest : undefined;
  useEffect(() => { setSurfaceRequest(undefined); }, [id]);
  const chatSurfaces = useMemo(() => ({
    session: id, active: visibleSurface,
    reveal(session: string, uri: string) {
      if (selection.current !== session) return;
      setSurfaceRequest({session, uri, overlay: !workbench.current?.revealTile('surfaces', 'chat')});
    },
  }), [id, visibleSurface]);
  return {
    chatSurfaces,
    surfaces: ({shown, detached}: {shown: boolean; detached: boolean}) => <SurfacesTile sessionId={id} isVisible={shown} isDetached={detached}
      request={request?.overlay ? undefined : request} onActive={setVisibleSurface} />,
    overlay: request?.overlay && <Dialog aria-label="Surfaces" isOpen variant="fullscreen" padding={0}
    onOpenChange={open => { if (!open) setSurfaceRequest(undefined); }}>
    <VStack gap={0} height="100%" minHeight={0}>
      <HStack gap={2} align="center" padding={2}>
        <Button label="Back to chat" variant="ghost" onClick={() => setSurfaceRequest(undefined)} />
        <Text weight="semibold">Surfaces</Text>
      </HStack>
      <SurfacesTile sessionId={id} isVisible isDetached={false} request={request} />
    </VStack>
  </Dialog>,
  };
}
