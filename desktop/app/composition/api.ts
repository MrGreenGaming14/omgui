import type {BusySendMode} from '../../features/preferences/shared/api';
import type {MermaidPreview} from '../../features/mermaid/shared/wiring';
import type {LocalImageStatus} from '../../features/images/shared/api';
import type {InspectedImage} from '../../features/images/shared/wiring';
import type {NotesCloseAnswer, ProjectNote} from '../../features/notes/shared/wiring';
import type {SessionLaunchChoices} from '../../features/session-controls/shared/api';
import type {WebAccessApi} from '../../features/web/shared/wiring';
import type {Tile} from '../../features/tiling/shared/api';
import type {
  DeliveryOutcome, HarnessChoice, PromptFile, SendOutcome, SessionChanges, SessionRow, SessionStartResult,
  TileEvent, TileNode, Transcript, UserTileCatalog, UserTileInput,
} from '../shared/api';
import type {FeatureApi} from './features';

declare module '../shared/api' {
  interface OmguiApi extends FeatureApi {
    readonly webAccess?: WebAccessApi;
    readonly fastRefresh?: {enabled: boolean; toggle(): Promise<void>};
    listSessions(): Promise<SessionRow[]>;
    watchSessionChanges(listener: (changes: SessionChanges | null) => void): () => void;
    listSessionPins(): Promise<string[]>;
    setSessionPinned(id: string, pinned: boolean): Promise<void>;
    listProjectPins(): Promise<string[]>;
    setProjectPinned(project: string, pinned: boolean): Promise<void>;
    renameProject(from: string, to: string): Promise<void>;
    deleteProject(project: string): Promise<void>;
    renameSession(id: string, title: string): Promise<void>;
    moveSession(id: string, project: string | null): Promise<void>;
    deleteSession(id: string): Promise<void>;
    transcript(id: string): Promise<Transcript>;
    renderMermaidPreview(source: string): Promise<MermaidPreview>;
    copyFullOutput(id: string, callId: string): Promise<{status: 'copied' | 'unavailable'}>;
    sentImage(id: string, key: string): Promise<Uint8Array | null>;
    harnesses(target?: 'omp2'): Promise<HarnessChoice[]>;
    startSession(harness: string, choices?: SessionLaunchChoices, project?: string): Promise<SessionStartResult>;
    reconnectSession(id: string): Promise<void>;
    send(id: string, text: string, images?: Uint8Array[], mode?: BusySendMode, files?: PromptFile[], turn?: string): Promise<SendOutcome>;
    awaitDelivery(id: string, receipt: string): Promise<DeliveryOutcome>;
    withdrawQueuedMessage(id: string, receipt: string): Promise<void>;
    answer(id: string, decision: string, values: string[], reason: string): Promise<void>;
    interrupt(id: string): Promise<void>;
    backgroundMode(): Promise<boolean>;
    setBackgroundMode(enabled: boolean): Promise<void>;
    quitApp(): Promise<void>;
    loadLayout(): Promise<unknown>;
    saveLayout(state: unknown): Promise<void>;
    authorizeTileWindow(tile: Tile): string | null;
    userTiles(revision: string | null): Promise<UserTileCatalog | null>;
    userTilePreview(source: string, sessionRead: boolean): Promise<TileNode>;
    saveUserTile(definition: UserTileInput): Promise<void>;
    grantUserTile(id: string, allow: boolean): Promise<void>;
    runUserTile(instance: string, session: string | null, event: TileEvent | null, revision: string): Promise<TileNode>;
    probeSessionImage(id: string, destination: string): Promise<LocalImageStatus>;
    readSessionImage(id: string, destination: string): Promise<InspectedImage | null>;
    listNoteProjects(): Promise<string[]>;
    chooseNoteProject(): Promise<string | null>;
    loadProjectNote(project: string): Promise<ProjectNote>;
    saveProjectNote(project: string, revision: string, text: string, shared: boolean): Promise<ProjectNote>;
    onNotesCloseRequested(listener: (id: number) => void): () => void;
    answerNotesClose(id: number, answer: NotesCloseAnswer): Promise<void>;
  }
}
