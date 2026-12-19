import type {BrowserWindow} from 'electron';
import {randomBytes} from 'node:crypto';
import {parseProjectName} from '../../../app/shared/projectName';
import {parseProjectOverview, parseProjectSummaries} from '../shared/projects';
import {projectsRequests} from '../shared/wiring';
import type {DesktopHandle} from '../../../app/host/api';

export interface ProjectsNative {
  projectSessionFolder(dataDir: string, project: string): Promise<{folder?: string | null; available: boolean}>;
  listProjects(dataDir: string): Promise<string>;
  projectOverview(dataDir: string, project: string): Promise<string>;
  createProject(dataDir: string, name: string, folder: string, instructions: string): Promise<string>;
  setProjectFolder(dataDir: string, project: string, folder: string): Promise<string>;
  saveProjectSettings(dataDir: string, project: string, inputJson: string): Promise<string>;
  setProjectSessionIncluded(dataDir: string, sessionId: string, included: boolean): Promise<boolean>;
}

interface HostFolderSelection {
  window: BrowserWindow;
  folder: string;
}

const MAX_HOST_SELECTIONS = 32;

export function registerProjects(
  handle: DesktopHandle,
  native: ProjectsNative,
  dataDir: string,
  chooseFolder: (window: BrowserWindow) => Promise<string | null>,
): void {
  const folderSelections = new Map<string, HostFolderSelection>();

  function clearSelectionsFor(window: BrowserWindow): void {
    for (const [token, entry] of folderSelections) {
      if (entry.window === window) {
        folderSelections.delete(token);
      }
    }
  }

  handle(projectsRequests.listProjects, async () =>
    parseProjectSummaries(await native.listProjects(dataDir)));
  handle(projectsRequests.projectWorkspace, async (_window, project) => {
    const {folder, available} = await native.projectSessionFolder(dataDir, project);
    return {folder: folder ?? null, available};
  });
  handle(projectsRequests.projectOverview, async (_window, project) =>
    parseProjectOverview(await native.projectOverview(dataDir, project)));
  handle(projectsRequests.chooseProjectFolder, async (window) => {
    const folder = await chooseFolder(window);
    if (folder === null) return null;
    clearSelectionsFor(window);
    while (folderSelections.size >= MAX_HOST_SELECTIONS) {
      const oldest = folderSelections.keys().next().value;
      if (oldest === undefined) break;
      folderSelections.delete(oldest);
    }
    const token = randomBytes(16).toString('hex');
    folderSelections.set(token, {window, folder});
    return {folder, token};
  });
  handle(projectsRequests.createProject, async (window, input) => {
    const entry = folderSelections.get(input.token);
    clearSelectionsFor(window);
    if (!entry || entry.window !== window) {
      throw new Error('The selected project folder expired. Choose the folder again.');
    }
    return parseProjectName(await native.createProject(dataDir, input.name, entry.folder, input.instructions));
  });
  handle(projectsRequests.setProjectFolder, async (window, project) => {
    const cwd = await chooseFolder(window);
    return cwd === null ? null : native.setProjectFolder(dataDir, project, cwd);
  });
  handle(projectsRequests.saveProjectSettings, async (_window, project, edit) =>
    parseProjectOverview(await native.saveProjectSettings(dataDir, project, JSON.stringify(edit))));
  handle(projectsRequests.setProjectSessionIncluded, async (_window, sessionId, included) =>
    Boolean(await native.setProjectSessionIncluded(dataDir, sessionId, included)));
}
