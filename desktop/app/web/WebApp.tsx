import {useLayoutEffect, useState, useSyncExternalStore, type Context, type ReactNode} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Heading} from '@astryxdesign/core/Heading';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {projectChoice, type ProjectChoice} from './api';
import type {WebClient, WebConnection} from './connection';
import {useMobileBrowser} from '../../ui/responsive';

interface WebAppProps {
  web: WebClient;
  WebConnected: Context<boolean>;
  children: ReactNode;
  attachTheme(root: HTMLElement): () => void;
}

export function WebWorkspace({state, WebConnected, children}: Pick<WebAppProps, 'WebConnected' | 'children'> & {state: WebConnection}) {
  return state.workspace && <WebConnected value={state.phase === 'connected'}>{children}</WebConnected>;
}

function MountedWorkspace({attachTheme, children}: Pick<WebAppProps, 'attachTheme' | 'children'>) {
  const mobile = useMobileBrowser();
  useLayoutEffect(() => {
    const view = window.visualViewport;
    if (!mobile || !view) return;
    const style = document.documentElement.style;
    const fit = () => {
      if (view.scale !== 1) return;
      style.setProperty('--web-height', `${view.height}px`);
      style.setProperty('--web-top', `${view.offsetTop}px`);
    };
    fit();
    view.addEventListener('resize', fit);
    view.addEventListener('scroll', fit);
    return () => {
      view.removeEventListener('resize', fit);
      view.removeEventListener('scroll', fit);
      style.removeProperty('--web-height');
      style.removeProperty('--web-top');
    };
  }, [mobile]);
  useLayoutEffect(() => {
    const detach = attachTheme(document.documentElement);
    return () => {
      detach();
      projectChoice.get()?.resolve(null);
    };
  }, [attachTheme]);
  return children;
}

function InstallHint() {
  const [standalone] = useState(() => matchMedia('(display-mode: standalone)'));
  const installed = useSyncExternalStore(listener => {
    standalone.addEventListener('change', listener);
    return () => standalone.removeEventListener('change', listener);
  }, () => standalone.matches);
  return installed ? null : <Text as="p" type="supporting" color="secondary">
    Want an app icon? Choose Install app in your browser menu or Share → Add to Home Screen, then request access from the installed app. It may need separate approval.
  </Text>;
}

function Access({state, web: {pair, retry}}: {state: WebConnection; web: WebClient}) {
  switch (state.phase) {
    case 'checking':
      return <Spinner label="Connecting to Oh My GUI…" />;
    case 'requesting':
      return <Spinner label="Requesting access…" />;
    case 'unpaired':
      return <>
        <Text as="p">Request access, then approve this browser in Oh My GUI on your computer.</Text>
        <Button label="Request access" variant="primary" onClick={() => void pair()} />
        <InstallHint />
      </>;
    case 'pending':
      return <>
        <Text as="p">On your computer, approve the Oh My GUI prompt only if it shows this code:</Text>
        <Heading level={2}>{state.code ?? 'No code received'}</Heading>
        <Spinner label="Waiting for approval…" />
      </>;
    case 'busy':
    case 'full':
      return <>
        <Text as="p">{state.phase === 'busy'
          ? 'Another browser is waiting for approval. Approve or deny it on the computer first.'
          : 'All 32 browser slots are in use. Revoke a browser in Settings → Web app on the computer first.'}</Text>
        <Button label="Try again" variant="primary" onClick={() => void pair()} />
      </>;
    case 'denied':
      return <>
        <Text as="p">The request for this browser was denied on your computer.</Text>
        <Button label="Request access again" variant="primary" onClick={() => void pair()} />
      </>;
    case 'revoked':
      return <>
        <Text as="p">This browser can no longer use Oh My GUI. Request access again only if you still need it.</Text>
        <Button label="Request access again" variant="primary" onClick={() => void pair()} />
      </>;
    default:
      return <>
        <Text as="p">Make sure Oh My GUI is running on your computer and this device is connected to your tailnet. This page keeps trying while it is open.</Text>
        <Button label="Try again" variant="primary" onClick={() => void retry()} />
      </>;
  }
}

const titles: Partial<Record<WebConnection['phase'], string>> = {
  pending: 'Approve this browser',
  denied: 'Access denied',
  revoked: 'Access revoked',
  offline: 'Cannot reach Oh My GUI',
};

function ProjectChooser({choice}: {choice: ProjectChoice}) {
  const [project, setProject] = useState(choice.projects[0] ?? '');
  const cancel = () => choice.resolve(null);
  return <Dialog isOpen aria-label="Choose a project" purpose="info" width="min(90vw, 30rem)" onOpenChange={open => { if (!open) cancel(); }}>
    <DialogHeader title="Choose a project" onOpenChange={open => { if (!open) cancel(); }} />
    <VStack gap={3} padding={3}>
      <Text as="p">Chats started from a browser run in a saved project folder on your computer.</Text>
      {choice.projects.length
        ? <Selector label="Project" value={project} width="100%" hasSearch={choice.projects.length > 8}
          options={choice.projects.map(value => ({value, label: value}))} onChange={setProject} />
        : <Text as="p" color="secondary">No saved projects yet. Add a project folder in Oh My GUI on your computer first.</Text>}
      <HStack gap={2} hAlign="end" wrap="wrap">
        <Button label="Cancel" variant="ghost" onClick={cancel} />
        <Button label="Start chat" variant="primary" isDisabled={!project} onClick={() => choice.resolve(project)} />
      </HStack>
    </VStack>
  </Dialog>;
}

export function WebApp({web, WebConnected, attachTheme, children}: WebAppProps) {
  const {connection} = web;
  const state = useSyncExternalStore(connection.subscribe, connection.get);
  const choice = useSyncExternalStore(projectChoice.subscribe, projectChoice.get);
  const blocked = state.phase !== 'connected' && state.phase !== 'reconnecting';
  return <>
    <WebWorkspace state={state} WebConnected={WebConnected}>
      <MountedWorkspace attachTheme={attachTheme}>{children}</MountedWorkspace>
    </WebWorkspace>
    {state.workspace && choice && <ProjectChooser key={choice.id} choice={choice} />}
    {state.phase === 'reconnecting' &&
      <div className="web-status"><Banner status="warning" role="status" title="Reconnecting to Oh My GUI…" /></div>}
    {blocked && <Dialog isOpen aria-label={titles[state.phase] ?? 'Connect this browser'} purpose="info"
      width="min(90vw, 30rem)" onOpenChange={() => {}}>
      <DialogHeader title={titles[state.phase] ?? 'Connect this browser'} />
      <VStack gap={3} padding={3} align="start">
        <Access state={state} web={web} />
      </VStack>
    </Dialog>}
  </>;
}
