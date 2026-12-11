import type {BrowserWindow} from 'electron';
import {parseNoteProject} from '../shared/notes';
import {parseProjectOverview, parseProjectSummaries, projectsRequests} from '../shared/projects';
import type {DesktopHandle} from './feature-host';

export interface ProjectsNative {
  listProjects(dataDir: string): Promise<string>;
  projectOverview(dataDir: string, project: string): Promise<string>;
  createProject(dataDir: string, name: string, folder: string, instructions: string): Promise<string>;
  setProjectFolder(dataDir: string, project: string, folder: string): Promise<string>;
  saveProjectSettings(dataDir: string, project: string, inputJson: string): Promise<string>;
  setProjectSessionIncluded(dataDir: string, sessionId: string, included: boolean): Promise<boolean>;
}

export function registerProjects(
  handle: DesktopHandle,
  native: ProjectsNative,
  dataDir: string,
  chooseFolder: (window: BrowserWindow) => Promise<string | null>,
): void {
  handle(projectsRequests.listProjects, async () =>
    parseProjectSummaries(await native.listProjects(dataDir)));
  handle(projectsRequests.projectOverview, async (_window, project) =>
    parseProjectOverview(await native.projectOverview(dataDir, project)));
  handle(projectsRequests.chooseProjectFolder, async (window) => chooseFolder(window));
  handle(projectsRequests.createProject, async (_window, input) =>
    parseNoteProject(await native.createProject(dataDir, input.name, input.folder, input.instructions)));
  handle(projectsRequests.setProjectFolder, async (window, project) => {
    const cwd = await chooseFolder(window);
    return cwd === null ? null : native.setProjectFolder(dataDir, project, cwd);
  });
  handle(projectsRequests.saveProjectSettings, async (_window, project, edit) =>
    parseProjectOverview(await native.saveProjectSettings(dataDir, project, JSON.stringify(edit))));
  handle(projectsRequests.setProjectSessionIncluded, async (_window, sessionId, included) =>
    Boolean(await native.setProjectSessionIncluded(dataDir, sessionId, included)));
}
