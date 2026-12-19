export const PROJECT_NOTE_STALE = 'Project notes changed on disk since they were loaded.';
export type NotesCloseAnswer = 'prompt' | 'allow' | 'cancel';

export interface ProjectNote {
  text: string;
  shared: boolean;
  revision: string;
}

export interface NotesApi {
  listNoteProjects(): Promise<string[]>;
  chooseNoteProject(): Promise<string | null>;
  loadProjectNote(project: string): Promise<ProjectNote>;
  saveProjectNote(project: string, revision: string, text: string, shared: boolean): Promise<ProjectNote>;
  onNotesCloseRequested(listener: (id: number) => void): () => void;
  answerNotesClose(id: number, answer: NotesCloseAnswer): Promise<void>;
}
