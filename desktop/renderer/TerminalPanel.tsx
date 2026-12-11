import {Fragment, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {assertTerminalCommand, terminalOutputLimit, type TerminalSnapshot} from '../shared/projectTerminal';
import {terminalRuns} from './terminalPalette';

const pollMs = 200;

/** The shared terminal transcript: SGR paint, a bounded scrollback and follow-tail. */
export function TerminalOutput({text, label}: {text: string; label: string}) {
  const runs = useMemo(() => terminalRuns(text), [text]);
  const transcript = useRef<HTMLPreElement>(null);
  const followsOutput = useRef(true);
  useLayoutEffect(() => {
    const element = transcript.current;
    if (element && followsOutput.current) element.scrollTop = element.scrollHeight;
  }, [text]);
  return <pre ref={transcript} tabIndex={0} className="terminal-output" aria-label={label} role="region"
    onScroll={event => {
      const {scrollTop, scrollHeight, clientHeight} = event.currentTarget;
      followsOutput.current = scrollHeight - scrollTop - clientHeight <= 1;
    }} style={{flex: '1 1 auto', minHeight: 'var(--spacing-8)', overflow: 'auto', margin: 0, padding: 'var(--spacing-2)',
      whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', background: 'var(--color-background-surface)'}}>
    {typeof runs === 'string' ? runs : runs.map(({text: chunk, fg, bg}, index) => fg || bg
      ? <Text key={index} type="inherit" color="inherit" style={{color: fg, backgroundColor: bg}}>{chunk}</Text>
      : <Fragment key={index}>{chunk}</Fragment>)}
  </pre>;
}

type Phase = 'idle' | 'starting' | 'running' | 'stopping';
type Request = {handle: string; timer?: number; running?: boolean; stopping?: boolean; writing?: boolean};
type Output = {text: string; truncated: boolean};
const emptyOutput: Output = {text: '', truncated: false};

export function TerminalPanel({session, project}: {session: string; project: string}) {
  const [phase, setPhase] = useState<Phase>('idle');
  const [notice, setNotice] = useState('Start a local shell for this project.');
  const [error, setError] = useState('');
  const [command, setCommand] = useState('');
  const [writing, setWriting] = useState(false);
  const [output, setOutput] = useState(emptyOutput);
  const active = useRef<Request | null>(null);
  const commandInput = useRef<HTMLTextAreaElement>(null);
  const api = window.omgui;

  useLayoutEffect(() => () => {
    const request = active.current;
    active.current = null;
    if (request && !request.stopping) {
      window.clearTimeout(request.timer);
      void api.terminalStop(session, request.handle).catch(() => {});
    }
  }, [api, session]);

  useLayoutEffect(() => {
    if (phase === 'running') commandInput.current?.focus();
  }, [phase]);

  function receive(request: Request, snapshot: TerminalSnapshot) {
    if (active.current !== request || request.stopping) return;
    if (snapshot.output || snapshot.truncated) {
      setOutput(previous => {
        const room = terminalOutputLimit - snapshot.output.length;
        return {
          text: (!snapshot.truncated && room > 0 ? previous.text.slice(-room) : '') + snapshot.output,
          truncated: previous.truncated || snapshot.truncated || previous.text.length > room,
        };
      });
    }
    if (snapshot.state === 'running') {
      if (!request.running) {
        request.running = true;
        setNotice('Shell running. Enter a single command line.');
        setPhase('running');
      }
      request.timer = window.setTimeout(async () => {
        try { receive(request, await api.terminalRead(session, request.handle)); }
        catch (cause) { void stop(request, cause); }
      }, pollMs);
    } else {
      active.current = null;
      setPhase('idle');
      setWriting(false);
      setNotice(snapshot.message ?? (snapshot.state === 'cancelled' ? 'Terminal was not started.' : 'Terminal exited.'));
    }
  }

  async function start() {
    if (active.current) return;
    const request: Request = {handle: crypto.randomUUID()};
    active.current = request;
    followsOutput.current = true;
    setOutput(emptyOutput);
    setCommand('');
    setError('');
    setPhase('starting');
    setNotice('Waiting for permission to start the shell…');
    try { receive(request, await api.terminalStart(session, request.handle)); }
    catch (cause) {
      if (active.current !== request || request.stopping) return;
      active.current = null;
      setPhase('idle');
      setNotice('Could not start the terminal.');
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  async function stop(request: Request, reason?: unknown) {
    if (active.current !== request || request.stopping) return;
    request.stopping = true;
    window.clearTimeout(request.timer);
    setPhase('stopping');
    try { await api.terminalStop(session, request.handle); }
    catch (cause) { reason ??= cause; }
    if (active.current !== request) return;
    active.current = null;
    setPhase('idle');
    setWriting(false);
    setNotice('Terminal stopped.');
    setError(reason == null ? '' : reason instanceof Error ? reason.message : String(reason));
  }

  async function submit() {
    const request = active.current;
    if (!request || phase !== 'running' || request.stopping || request.writing || !command.trim()) return;
    try { assertTerminalCommand(command); }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      return;
    }
    request.writing = true;
    setWriting(true);
    setError('');
    try {
      await api.terminalSubmit(session, request.handle, command);
      if (active.current === request && !request.stopping) setCommand(current => current === command ? '' : current);
    } catch (cause) {
      if (active.current === request && !request.stopping) setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      request.writing = false;
      if (active.current === request && !request.stopping) setWriting(false);
    }
  }

  return <VStack as="section" aria-label={`Terminal for ${project}`} width="100%" height="100%" minHeight={0}
    padding={3} gap={2} isScrollable style={{minWidth: 0}}>
    <Text as="h3" wordBreak="break-all">Terminal · {project}</Text>
    <HStack gap={2} wrap="wrap">
      {phase === 'idle'
        ? <Button label="Start terminal" size="sm" variant="primary" onClick={() => void start()} />
        : <Button label={phase === 'starting' ? 'Cancel start' : 'Stop terminal'} size="sm"
          isDisabled={phase === 'stopping'} onClick={() => { if (active.current) void stop(active.current); }} />}
      <Text role="status" type="supporting">{notice}</Text>
    </HStack>
    {error && <VStack role="alert" style={{color: 'var(--color-error)'}}>
      <Text type="supporting" color="inherit" wordBreak="break-word">{error}</Text>
    </VStack>}
    {output.truncated && <Text type="supporting">Older terminal output was omitted.</Text>}
    {(phase === 'running' || output.text) && <TerminalOutput text={output.text} label="Terminal output" />}
    {phase === 'running' && <form onSubmit={event => { event.preventDefault(); void submit(); }} onKeyDown={event => {
      if (event.target !== commandInput.current || event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing) return;
      event.preventDefault();
      if (!event.repeat) void submit();
    }}>
      <VStack gap={2} align="start">
        <TextArea ref={commandInput} label="Command" controlClassName="terminal-command" width="100%" rows={1} value={command}
          enterKeyHint="go" hasAutoCorrect={false} hasSpellCheck={false} autoCapitalize="none"
          onChange={value => { setCommand(value); setError(''); }} />
        <Button type="submit" label="Run command" size="sm" isLoading={writing} isDisabled={writing || !command.trim()} />
      </VStack>
    </form>}
  </VStack>;
}
