import React, {useLayoutEffect, useRef, useState} from 'react';
import {createRoot} from 'react-dom/client';
import {flushSync} from 'react-dom';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/theme.css';
import '@astryxdesign/theme-neutral/fonts.css';
import {neutralTheme} from '@astryxdesign/theme-neutral/built';
import {Theme} from '@astryxdesign/core/theme';
import {HStack} from '@astryxdesign/core/HStack';
import {VStack} from '@astryxdesign/core/VStack';
import {Heading} from '@astryxdesign/core/Heading';
import {Text} from '@astryxdesign/core/Text';
import {Button} from '@astryxdesign/core/Button';
import {List, ListItem} from '@astryxdesign/core/List';
import {Banner} from '@astryxdesign/core/Banner';
import {ChatComposer, ChatComposerInput} from '@astryxdesign/core/Chat';
import {TextInput} from '@astryxdesign/core/TextInput';

const actions = [];
const send = ({id: session, epoch}, action) => actions.push({session, epoch, ...action});
const maxImage = 1024 * 1024;

function Composer({view, draft, setDraft}) {
  const file = useRef(null);
  const [error, setError] = useState('');
  async function attach(image) {
    if (!image) return;
    if (image.type !== 'image/png' || !image.size || image.size > maxImage) {
      setError('Choose a PNG image under 1 MiB.');
      return;
    }
    try {
      const bytes = new Uint8Array(await image.arrayBuffer());
      let data = '';
      for (let i = 0; i < bytes.length; i += 8192) {
        data += String.fromCharCode(...bytes.subarray(i, i + 8192));
      }
      send(view, {kind: 'attach', name: image.name, data: btoa(data)});
      setError('');
    } catch {
      setError('Could not read the selected image.');
    }
  }

  return <VStack as="footer" className="composer" paddingInline={4} paddingBlock={3} gap={2}>
    {view.attachment && <HStack gap={2} align="center">
      <Text size="sm">{view.attachment}</Text>
      <Button label={`Remove ${view.attachment}`} size="sm" variant="ghost"
        onClick={() => send(view, {kind: 'removeAttachment'})} />
    </HStack>}
    <ChatComposer density="compact" elevation="none" value={draft} onChange={setDraft}
      onSubmit={text => send(view, {kind: 'prompt', text})}
      input={<ChatComposerInput label="Message" placeholder="Message the assistant…" onFiles={files => attach(files[0])} />}
      footerActions={<>
        <input ref={file} type="file" accept="image/png" hidden onChange={event => {
          attach(event.currentTarget.files[0]);
          event.currentTarget.value = '';
        }} />
        <Button label="Attach image" size="sm" variant="ghost" onClick={() => file.current.click()} />
      </>} status={error ? {type: 'error', message: error} : undefined} />
  </VStack>;
}

function Transcript({view}) {
  const scroll = useRef(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    if (follow.current) scroll.current.scrollTop = scroll.current.scrollHeight;
  }, [view.rows]);

  return <VStack as="section" className="transcript" aria-label="Transcript" tabIndex={0} ref={scroll}
    paddingInline={4} paddingBlock={3} gap={3} onScroll={event => {
      const {scrollHeight, scrollTop, clientHeight} = event.currentTarget;
      follow.current = scrollHeight - scrollTop - clientHeight < 32;
    }}>
    {view.rows.map(row => row.kind === 'message' ?
      <VStack as="article" className={row.role === 'user' ? 'user message' : 'message'} key={row.id} padding={3} gap={1}>
        <Text size="sm" weight="semibold" color="secondary">{row.role === 'user' ? 'You' : 'Assistant'}</Text>
        <Text as="p">{row.text}</Text>
      </VStack> :
      <VStack key={row.id} gap={2}>
        <Banner status="warning" title={row.title} description={row.text} collapsible={false} />
        <HStack gap={2}>
          <Button label="Allow once" variant="primary" size="sm"
            onClick={() => send(view, {kind: 'answer', decision: row.id, allow: true})} />
          <Button label="Deny" variant="destructive" size="sm"
            onClick={() => send(view, {kind: 'answer', decision: row.id, allow: false})} />
        </HStack>
      </VStack>)}
  </VStack>;
}

function SideQuestions({view, expanded}) {
  const [draft, setDraft] = useState('');
  const submit = () => {
    const question = draft.trim();
    if (!question) return;
    send(view, {kind: 'sideQuestion', question});
    setDraft('');
  };
  return <VStack as="aside" aria-label="Side Questions" id="side-questions" hidden={!expanded}
    className="inspector" gap={3} padding={3}>
    <Heading level={2}>Side Questions</Heading>
    <Text size="sm" color="secondary">Ask without interrupting the main conversation.</Text>
    <TextInput label="Side question" value={draft} onChange={setDraft} onEnter={submit} />
    <Button label="Ask side question" size="sm" variant="secondary" onClick={submit} isDisabled={!draft.trim()} />
    <VStack aria-live="polite" gap={3}>
      {view.side.map(record => <VStack as="article" key={record.id} className="side-answer" gap={1}>
        <Heading level={3}>{record.question}</Heading>
        <Text as="p">{record.answer}</Text>
        {record.running && <Text size="sm" color="secondary">Answering…</Text>}
      </VStack>)}
    </VStack>
  </VStack>;
}

function Workspace({view}) {
  const [inspector, setInspector] = useState(() => window.innerWidth >= 960);
  const [navigation, setNavigation] = useState(false);
  const [drafts, setDrafts] = useState({});
  return <Theme theme={neutralTheme} mode={view.mode}>
    <VStack as="article" className="window" width="100%">
      <HStack as="header" className="titlebar" align="center" justify="between" paddingInline={3} paddingBlock={2}>
        <Button className="navigation-toggle" label="Sessions" variant="ghost" size="sm"
          aria-controls="sessions" aria-expanded={navigation} onClick={() => setNavigation(!navigation)} />
        <HStack align="center" gap={2}>
          <Text weight="bold">Oh My GUI</Text>
          <Text className="local-workspace" size="sm" color="secondary">Local workspace</Text>
        </HStack>
        <Button label="Side Questions" variant="ghost" size="sm" aria-controls="side-questions" aria-expanded={inspector}
          onClick={() => setInspector(!inspector)} />
      </HStack>
      <HStack align="stretch" className="workbench">
        <VStack as="nav" aria-label="Sessions" id="sessions" className={`sidebar${navigation ? ' is-open' : ''}`} gap={2} padding={2}>
          <VStack paddingInline={2}><Text size="sm" color="secondary" weight="semibold">Sessions</Text></VStack>
          <List density="compact">
            {view.sessions.map(({id, title}) => <ListItem key={id} label={title} isSelected={view.id === id}
              onClick={() => { send(view, {kind: 'switch', target: id}); setNavigation(false); }} />)}
          </List>
        </VStack>
        <VStack as="main" key={`conversation:${view.id}`} className="main-column">
          <VStack className="session-title" gap={1} paddingInline={4} paddingBlock={3}>
            <Text size="sm" color="secondary">omgui / {view.title}</Text>
            <Heading level={1}>{view.title}</Heading>
            <Text role="status" size="sm" color="secondary">{view.state}</Text>
          </VStack>
          <Transcript view={view} />
          <Composer view={view} draft={drafts[view.id] ?? ''}
            setDraft={text => setDrafts(previous => ({...previous, [view.id]: text}))} />
        </VStack>
        <SideQuestions key={`side:${view.id}`} view={view} expanded={inspector} />
      </HStack>
    </VStack>
  </Theme>;
}

const root = createRoot(document.getElementById('workspace'));
Object.defineProperty(window, 'workspace', {value: Object.freeze({
  take: () => [actions.shift() ?? null],
  present(view) {
    const started = performance.now();
    flushSync(() => root.render(<Workspace view={view} />));
    document.querySelector('.transcript').getBoundingClientRect();
    return performance.now() - started;
  },
})});
