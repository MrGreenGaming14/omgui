import type {BrowserWindow} from 'electron';
import {stat} from 'node:fs/promises';
import type {Transcript} from '../shared/api';
import {parseSessionId} from '../shared/ipc';
import {
  parseAgentTranscriptPayload,
  parseBtwRecord,
  parseBtwSnapshot,
  parseHarnessesOverview,
  parseRewindResult,
  parseSessionActivitySnapshot,
  parseSessionTreeSnapshot,
  sessionActivityRequests,
} from '../shared/sessionActivity';
import type {DesktopHandle} from './feature-host';

export interface SessionActivityNative {
  sessionActivity(dataDir: string, sessionId: string): Promise<string>;
  sessionAgentTranscript(dataDir: string, sessionId: string, nodeId: string): Promise<string>;
  sessionAgentDetach(dataDir: string, sessionId: string, nodeId: string): Promise<string>;
  sessionJobStop(dataDir: string, sessionId: string, nodeId: string): Promise<void>;
  sessionTree(dataDir: string, sessionId: string): Promise<string>;
  sessionTreeFork(dataDir: string, sessionId: string, nodeId: string): Promise<string>;
  sessionTreeRewind(dataDir: string, sessionId: string, nodeId: string): Promise<string>;
  sessionBtw(dataDir: string, sessionId: string): Promise<string>;
  sessionBtwAsk(dataDir: string, sessionId: string, question: string, recordId?: string): Promise<string>;
  sessionBtwCancel(dataDir: string, sessionId: string, recordId?: string): Promise<boolean>;
  harnessesOverview(dataDir: string): Promise<string>;
  harnessesSetDefault(dataDir: string, id: string): Promise<string>;
  harnessesSetExecutable(dataDir: string, id: string, executable?: string): Promise<string>;
}

const PREVIEW_LINES = 5;

// Walk backwards so expanding several cards doesn't split or send entire transcripts over IPC.
export function agentTranscriptPreview(messages: Transcript['messages']): string {
  const lines: string[] = [];
  for (let i = messages.length - 1; i >= 0 && lines.length < PREVIEW_LINES; i--) {
    const {text, activity} = messages[i];
    const content = text || activity?.label;
    if (!content) continue;
    let end = content.endsWith('\n') ? content.length - 1 : content.length;
    while (lines.length < PREVIEW_LINES) {
      const start = end === 0 ? 0 : content.lastIndexOf('\n', end - 1) + 1;
      lines.push(content.slice(start, content[end - 1] === '\r' ? end - 1 : end));
      if (!start) break;
      end = start - 1;
    }
  }
  return lines.reverse().join('\n');
}

export function registerSessionActivity(
  handle: DesktopHandle,
  native: SessionActivityNative,
  dataDir: string,
  chooseExecutable: (window: BrowserWindow, harness: string) => Promise<string | null>,
): void {
  handle(sessionActivityRequests.sessionActivity, async (_window, sessionId) =>
    parseSessionActivitySnapshot(await native.sessionActivity(dataDir, sessionId)));

  const readTranscript = async (_window: BrowserWindow, sessionId: string, nodeId: number) =>
    parseAgentTranscriptPayload(await native.sessionAgentTranscript(dataDir, sessionId, String(nodeId)));
  handle(sessionActivityRequests.sessionAgentTranscript, readTranscript);
  handle(sessionActivityRequests.sessionAgentTranscriptPreview, async (window, sessionId, nodeId) => {
    const {transcript} = await readTranscript(window, sessionId, nodeId);
    return agentTranscriptPreview(transcript.messages);
  });

  handle(sessionActivityRequests.sessionAgentDetach, async (_window, sessionId, nodeId) =>
    parseSessionId(await native.sessionAgentDetach(dataDir, sessionId, String(nodeId))));

  handle(sessionActivityRequests.sessionJobStop, async (_window, sessionId, nodeId) =>
    native.sessionJobStop(dataDir, sessionId, String(nodeId)));

  handle(sessionActivityRequests.sessionTree, async (_window, sessionId) =>
    parseSessionTreeSnapshot(await native.sessionTree(dataDir, sessionId)));

  handle(sessionActivityRequests.sessionTreeFork, async (_window, sessionId, nodeId) =>
    parseSessionId(await native.sessionTreeFork(dataDir, sessionId, String(nodeId))));

  handle(sessionActivityRequests.sessionTreeRewind, async (_window, sessionId, nodeId) =>
    parseRewindResult(await native.sessionTreeRewind(dataDir, sessionId, String(nodeId))));

  handle(sessionActivityRequests.sessionBtw, async (_window, sessionId) =>
    parseBtwSnapshot(await native.sessionBtw(dataDir, sessionId)));

  handle(sessionActivityRequests.sessionBtwAsk, async (_window, sessionId, question, recordId) =>
    parseBtwRecord(await native.sessionBtwAsk(dataDir, sessionId, question, recordId ?? undefined)));

  handle(sessionActivityRequests.sessionBtwCancel, async (_window, sessionId, recordId) =>
    native.sessionBtwCancel(dataDir, sessionId, recordId ?? undefined));

  handle(sessionActivityRequests.harnessesOverview, async () =>
    parseHarnessesOverview(await native.harnessesOverview(dataDir)));

  handle(sessionActivityRequests.harnessesSetDefault, async (_window, id) =>
    parseHarnessesOverview(await native.harnessesSetDefault(dataDir, id)));

  // The program runs as soon as it is saved (version probe), so only a file the user picked in a
  // native dialog is accepted.
  handle(sessionActivityRequests.harnessesChooseExecutable, async (window, id) => {
    const executable = await chooseExecutable(window, id);
    if (executable === null) return parseHarnessesOverview(await native.harnessesOverview(dataDir));
    if (!(await stat(executable)).isFile()) throw new Error(`${executable} isn't a file`);
    return parseHarnessesOverview(await native.harnessesSetExecutable(dataDir, id, executable));
  });

  handle(sessionActivityRequests.harnessesResetExecutable, async (_window, id) =>
    parseHarnessesOverview(await native.harnessesSetExecutable(dataDir, id, undefined)));
}
