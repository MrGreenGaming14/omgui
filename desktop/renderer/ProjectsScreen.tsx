import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {ProjectOverview, ProjectSettingsEdit, ProjectSummary} from '../shared/projects';
import {ProjectActionDialog, type ProjectAction} from './ProjectActionDialog';
import {
  addPinnedFile,
  canCreateProject,
  deleteProjectDescription,
  digestStatusText,
  draftFromOverview,
  filterProjects,
  formatProjectSessionMeta,
  formatProjectSummaryMeta,
  isProjectSettingsDirty,
  removePinnedFile,
  sessionCountLabel,
} from './projectsScreenModel';

interface ProjectsScreenProps {
  projectPins: ReadonlySet<string> | null;
  revision: number;
  onPinProject: (project: string, pinned: boolean) => Promise<void>;
  onSelectSession: (id: string) => void;
  onNewInProject: (project: string) => void;
  onProjectChanged: (project: string, renamedTo?: string) => void;
}

type ScreenMode =
  | {kind: 'list'}
  | {kind: 'create'}
  | {kind: 'detail'; project: string};

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

function ErrorNote({children}: {children: string}) {
  return (
    <VStack role="alert" style={{color: 'var(--color-text-error)'}}>
      <Text type="supporting" color="inherit">{children}</Text>
    </VStack>
  );
}

export function ProjectsScreen({
  projectPins,
  revision,
  onPinProject,
  onSelectSession,
  onNewInProject,
  onProjectChanged,
}: ProjectsScreenProps) {
  const [mode, setMode] = useState<ScreenMode>({kind: 'list'});
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [listLoading, setListLoading] = useState(true);
  const [listError, setListError] = useState<string>();
  const [query, setQuery] = useState('');
  const [now, setNow] = useState(() => Date.now());
  const [action, setAction] = useState<ProjectAction>();

  // Create form state
  const [newName, setNewName] = useState('');
  const [newFolder, setNewFolder] = useState('');
  const [newFolderToken, setNewFolderToken] = useState<string | null>(null);
  const [newInstructions, setNewInstructions] = useState('');
  const [choosingFolder, setChoosingFolder] = useState(false);
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState<string>();

  // Overview detail state
  const [overview, setOverview] = useState<ProjectOverview | null>(null);
  const [overviewLoading, setOverviewLoading] = useState(false);
  const [overviewError, setOverviewError] = useState<string>();
  const [draft, setDraft] = useState<ProjectSettingsEdit | null>(null);
  const [newPinPath, setNewPinPath] = useState('');
  const [newPinNote, setNewPinNote] = useState('');
  const [savingSettings, setSavingSettings] = useState(false);
  const [settingsError, setSettingsError] = useState<string>();
  const [changingFolder, setChangingFolder] = useState(false);
  const [togglingSessionId, setTogglingSessionId] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deletingProject, setDeletingProject] = useState(false);

  const listRequest = useRef(0);
  const overviewRequest = useRef(0);
  const draftDirtyRef = useRef(false);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const loadProjects = useCallback(async () => {
    const request = ++listRequest.current;
    setListError(undefined);
    try {
      const rows = await window.omgui.listProjects();
      if (request !== listRequest.current) return;
      setProjects(rows);
    } catch (error) {
      if (request === listRequest.current) {
        setListError(`Can't list projects: ${errorMessage(error)}`);
      }
    } finally {
      if (request === listRequest.current) setListLoading(false);
    }
  }, []);

  const loadOverview = useCallback(async (project: string, {resetDraft = false} = {}) => {
    const request = ++overviewRequest.current;
    setOverviewLoading(true);
    setOverviewError(undefined);
    try {
      const next = await window.omgui.projectOverview(project);
      if (request !== overviewRequest.current) return;
      setOverview(next);
      if (resetDraft || !draftDirtyRef.current) {
        setDraft(draftFromOverview(next));
      }
    } catch (error) {
      if (request === overviewRequest.current) {
        setOverviewError(`Can't load project ${project}: ${errorMessage(error)}`);
      }
    } finally {
      if (request === overviewRequest.current) setOverviewLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadProjects();
    if (mode.kind === 'detail') {
      void loadOverview(mode.project);
    }
  }, [loadOverview, loadProjects, mode.kind === 'detail' ? mode.project : '', revision]);

  useEffect(() => {
    const onFocus = () => {
      void loadProjects();
      if (mode.kind === 'detail') {
        void loadOverview(mode.project);
      }
    };
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [loadOverview, loadProjects, mode]);

  const dirty = Boolean(overview && draft && isProjectSettingsDirty(overview, draft));
  draftDirtyRef.current = dirty;

  const filteredProjects = useMemo(
    () => filterProjects(projects, query, projectPins),
    [projectPins, projects, query],
  );

  function openProjectDetail(project: string) {
    setOverview(null);
    setDraft(null);
    setOverviewError(undefined);
    setSettingsError(undefined);
    setNewPinPath('');
    setNewPinNote('');
    setConfirmDelete(false);
    setMode({kind: 'detail', project});
  }

  function startNewProject() {
    setNewName('');
    setNewFolder('');
    setNewFolderToken(null);
    setNewInstructions('');
    setCreateError(undefined);
    setMode({kind: 'create'});
  }

  async function pickNewProjectFolder() {
    if (choosingFolder || creating) return;
    setChoosingFolder(true);
    setCreateError(undefined);
    try {
      const chosen = await window.omgui.chooseProjectFolder();
      if (chosen !== null) {
        setNewFolder(chosen.folder);
        setNewFolderToken(chosen.token);
      }
    } catch (error) {
      setCreateError(errorMessage(error));
    } finally {
      setChoosingFolder(false);
    }
  }

  async function submitCreateProject() {
    if (!canCreateProject(newName, newFolder, newFolderToken, creating) || newFolderToken === null) return;
    setCreating(true);
    setCreateError(undefined);
    try {
      const createdName = await window.omgui.createProject({
        name: newName,
        token: newFolderToken,
        instructions: newInstructions,
      });
      setNewFolder('');
      setNewFolderToken(null);
      onProjectChanged(createdName, createdName);
      await loadProjects();
      openProjectDetail(createdName);
    } catch (error) {
      setNewFolder('');
      setNewFolderToken(null);
      setCreateError(errorMessage(error));
    } finally {
      setCreating(false);
    }
  }

  async function handleChangeFolder(project: string) {
    if (changingFolder) return;
    setChangingFolder(true);
    setSettingsError(undefined);
    try {
      const folder = await window.omgui.setProjectFolder(project);
      if (folder !== null) {
        onProjectChanged(project, project);
        await Promise.all([loadProjects(), loadOverview(project)]);
      }
    } catch (error) {
      setSettingsError(`Can't change the folder of ${project}: ${errorMessage(error)}`);
    } finally {
      setChangingFolder(false);
    }
  }

  async function handleSaveSettings(project: string) {
    if (!draft || savingSettings || !dirty) return;
    setSavingSettings(true);
    setSettingsError(undefined);
    try {
      const updated = await window.omgui.saveProjectSettings(project, draft);
      setOverview(updated);
      setDraft(draftFromOverview(updated));
    } catch (error) {
      setSettingsError(errorMessage(error));
    } finally {
      setSavingSettings(false);
    }
  }

  function handleRevertSettings() {
    if (!overview || savingSettings) return;
    setDraft(draftFromOverview(overview));
    setSettingsError(undefined);
  }

  function handleAddPin() {
    if (!draft) return;
    const result = addPinnedFile(draft.pinned, newPinPath, newPinNote);
    if (!result.added) return;
    setDraft({...draft, pinned: result.pinned});
    setNewPinPath('');
    setNewPinNote('');
  }

  async function handleToggleExcluded(project: string, sessionId: string, included: boolean) {
    if (togglingSessionId) return;
    setTogglingSessionId(sessionId);
    setSettingsError(undefined);
    try {
      await window.omgui.setProjectSessionIncluded(sessionId, included);
      await loadOverview(project);
    } catch (error) {
      setSettingsError(`Can't change the session's context toggle: ${errorMessage(error)}`);
    } finally {
      setTogglingSessionId(null);
    }
  }

  async function handleDeleteProject(project: string) {
    if (deletingProject) return;
    setDeletingProject(true);
    setSettingsError(undefined);
    try {
      await window.omgui.deleteProject(project);
      setConfirmDelete(false);
      setOverview(null);
      setDraft(null);
      setMode({kind: 'list'});
      onProjectChanged(project);
      await loadProjects();
    } catch (error) {
      setSettingsError(`Can't delete project ${project}: ${errorMessage(error)}`);
    } finally {
      setDeletingProject(false);
    }
  }

  if (mode.kind === 'create') {
    const canSubmit = canCreateProject(newName, newFolder, newFolderToken, creating);
    return (
      <VStack as="section" aria-label="New project" className="standalone-projects" gap={3}>
        <HStack gap={2} align="center" justify="between" wrap="wrap">
          <Heading level={2}>New project</Heading>
          <Button label="Back to projects" size="sm" variant="ghost" isDisabled={creating} onClick={() => setMode({kind: 'list'})} />
        </HStack>

        <Card>
          <VStack gap={3}>
            <TextInput
              label="Name"
              placeholder="Launch plan"
              value={newName}
              isReadOnly={creating}
              hasAutoFocus
              width="100%"
              onChange={setNewName}
              onEnter={() => void submitCreateProject()}
            />
            <VStack gap={1}>
              <HStack gap={2} align="end" wrap="wrap">
                <StackItem size="fill">
                  <TextInput
                    label="Folder"
                    placeholder="Choose a folder…"
                    value={newFolder}
                    isReadOnly
                    width="100%"
                  />
                </StackItem>
                <Button
                  label="Choose…"
                  size="sm"
                  variant="secondary"
                  isLoading={choosingFolder}
                  isDisabled={creating}
                  onClick={() => void pickNewProjectFolder()}
                />
              </HStack>
              <Text type="supporting" color="secondary">
                This is the working folder for new chats in this project.
              </Text>
            </VStack>
            <VStack gap={1}>
              <TextArea
                label="Shared instructions"
                placeholder="Conventions, constraints, where things live…"
                rows={4}
                width="100%"
                value={newInstructions}
                isReadOnly={creating}
                onChange={setNewInstructions}
              />
              <Text type="supporting" color="secondary">
                Optional. Given to every chat in this project, like a CLAUDE.md for the whole project.
              </Text>
            </VStack>
            {createError && <ErrorNote>{createError}</ErrorNote>}
            <HStack gap={2} hAlign="end" wrap="wrap">
              <Button label="Cancel" size="sm" variant="ghost" isDisabled={creating} onClick={() => setMode({kind: 'list'})} />
              <Button
                label={creating ? 'Creating…' : 'Create project'}
                size="sm"
                variant="primary"
                isLoading={creating}
                isDisabled={!canSubmit}
                onClick={() => void submitCreateProject()}
              />
            </HStack>
          </VStack>
        </Card>
      </VStack>
    );
  }

  if (mode.kind === 'detail') {
    const projectName = mode.project;
    const isPinned = Boolean(projectPins?.has(projectName));
    const sessionsCount = overview?.sessions.length ?? null;
    const statusText = settingsError
      ? settingsError
      : savingSettings
        ? 'Saving…'
        : dirty
          ? 'Unsaved changes'
          : 'All changes saved';

    return (
      <VStack as="section" aria-label={`Project ${projectName}`} className="standalone-projects" gap={3}>
        <HStack gap={2} align="center" justify="between" wrap="wrap">
          <VStack gap={1}>
            <HStack gap={2} align="center" wrap="wrap">
              <Button label="← All projects" size="sm" variant="ghost" onClick={() => setMode({kind: 'list'})} />
              <Heading level={2}>{projectName}</Heading>
            </HStack>
            {overview && (
              <HStack gap={2} align="center" wrap="wrap">
                <Text type="supporting" color="secondary" wordBreak="break-all">
                  {overview.cwd ?? 'No folder'} · {sessionCountLabel(overview.sessions.length)}
                </Text>
                {window.omgui.webAccess && <Button
                  label={overview.cwd ? 'Change folder…' : 'Set folder…'}
                  size="sm"
                  variant="ghost"
                  isLoading={changingFolder}
                  onClick={() => void handleChangeFolder(projectName)}
                />}
              </HStack>
            )}
          </VStack>
          <HStack gap={2} align="center" wrap="wrap">
            <Button label="New chat" size="sm" variant="primary" onClick={() => onNewInProject(projectName)} />
            <Button
              label={isPinned ? 'Unpin' : 'Pin'}
              size="sm"
              variant="secondary"
              isDisabled={!projectPins}
              onClick={() => void onPinProject(projectName, !isPinned)}
            />
            <Button label="Rename…" size="sm" variant="secondary" onClick={() => setAction({kind: 'rename', project: projectName})} />
            <Button label="Refresh" size="sm" variant="ghost" isLoading={overviewLoading} onClick={() => void loadOverview(projectName)} />
          </HStack>
        </HStack>

        {overviewError && (
          <VStack gap={2} hAlign="start">
            <ErrorNote>{overviewError}</ErrorNote>
            <Button label="Retry" size="sm" variant="secondary" onClick={() => void loadOverview(projectName)} />
          </VStack>
        )}

        {!overview && !overviewError && (
          <Text role="status" type="supporting" color="secondary">Loading project…</Text>
        )}

        {overview && draft && (
          <>
            <Card>
              <VStack gap={3}>
                <VStack gap={1}>
                  <Heading level={3}>Shared instructions</Heading>
                  <Text type="supporting" color="secondary">
                    Given to every chat in this project, like a CLAUDE.md for the whole project.
                  </Text>
                  <TextArea
                    label="Shared instructions"
                    isLabelHidden
                    placeholder="Conventions, constraints, where things live…"
                    rows={5}
                    width="100%"
                    value={draft.instructions}
                    isReadOnly={savingSettings}
                    onChange={instructions => setDraft({...draft, instructions})}
                  />
                </VStack>

                <VStack gap={2}>
                  <Heading level={3}>Pinned files</Heading>
                  {draft.pinned.length === 0 ? (
                    <Text type="supporting" color="secondary">
                      No pinned files. Type the path of a file every chat should know about.
                    </Text>
                  ) : (
                    <List edge="flush" density="compact" hasDividers>
                      {draft.pinned.map((pin, index) => (
                        <ListItem
                          key={pin.path}
                          label={pin.note ? `${pin.path} · ${pin.note}` : pin.path}
                          endContent={
                            <Button
                              label="Remove"
                              size="sm"
                              variant="ghost"
                              isDisabled={savingSettings}
                              onClick={() => setDraft({...draft, pinned: removePinnedFile(draft.pinned, index)})}
                            />
                          }
                        />
                      ))}
                    </List>
                  )}
                  <HStack gap={2} align="end" wrap="wrap">
                    <StackItem size="fill">
                      <TextInput
                        label="File path"
                        placeholder="src/main.ts"
                        value={newPinPath}
                        isReadOnly={savingSettings}
                        width="100%"
                        onChange={setNewPinPath}
                        onEnter={handleAddPin}
                      />
                    </StackItem>
                    <StackItem size="fill">
                      <TextInput
                        label="Why it matters (optional)"
                        placeholder="Why it matters (optional)"
                        value={newPinNote}
                        isReadOnly={savingSettings}
                        width="100%"
                        onChange={setNewPinNote}
                        onEnter={handleAddPin}
                      />
                    </StackItem>
                    <Button
                      label="Add pin"
                      size="sm"
                      variant="secondary"
                      isDisabled={savingSettings || !newPinPath.trim()}
                      onClick={handleAddPin}
                    />
                  </HStack>
                </VStack>

                <VStack gap={1}>
                  <Heading level={3}>Digest model</Heading>
                  <Text type="supporting" color="secondary">
                    Model or role that writes session digests. Empty uses omp’s smol role.
                  </Text>
                  <TextInput
                    label="Digest model"
                    isLabelHidden
                    placeholder="@smol"
                    value={draft.digestModel ?? ''}
                    isReadOnly={savingSettings}
                    width="100%"
                    onChange={value => setDraft({...draft, digestModel: value || null})}
                  />
                </VStack>

                <HStack gap={2} align="center" justify="between" wrap="wrap">
                  <VStack role={settingsError ? 'alert' : 'status'}
                    style={settingsError ? {color: 'var(--color-text-error)'} : undefined}>
                    <Text type="supporting" color={settingsError ? 'inherit' : 'secondary'}>{statusText}</Text>
                  </VStack>
                  <HStack gap={2}>
                    <Button
                      label="Revert"
                      size="sm"
                      variant="ghost"
                      isDisabled={!dirty || savingSettings}
                      onClick={handleRevertSettings}
                    />
                    <Button
                      label={savingSettings ? 'Saving…' : 'Save'}
                      size="sm"
                      variant="primary"
                      isLoading={savingSettings}
                      isDisabled={!dirty || savingSettings}
                      onClick={() => void handleSaveSettings(projectName)}
                    />
                  </HStack>
                </HStack>
              </VStack>
            </Card>

            <Card>
              <VStack gap={2}>
                <HStack gap={2} align="center">
                  <Heading level={3}>Sessions</Heading>
                  <Badge label={overview.sessions.length} />
                </HStack>
                <Text type="supporting" color="secondary">
                  Each session’s digest is shared with new chats in this project. Turn a session off to keep it out.
                </Text>
                {overview.sessions.length === 0 ? (
                  <Text color="secondary">No sessions in this project yet.</Text>
                ) : (
                  <List edge="flush" density="compact" hasDividers>
                    {overview.sessions.map(session => {
                      const title = session.title?.trim() || 'Untitled session';
                      const status = digestStatusText(session);
                      return (
                        <ListItem
                          key={session.id}
                          label={
                            <VStack gap={0.5}>
                              <Text weight="semibold">{title}</Text>
                              <Text type="supporting" color="secondary"
                                style={status.tone === 'warn' ? {color: 'var(--color-text-warning)'} : undefined}>
                                {formatProjectSessionMeta(session, now)}
                              </Text>
                              {session.digestSummary && (
                                <Text type="supporting" color="secondary">{session.digestSummary}</Text>
                              )}
                              {session.digestDecisions.map((decision, idx) => (
                                <Text key={idx} type="supporting" color="secondary">• {decision}</Text>
                              ))}
                            </VStack>
                          }
                          endContent={
                            <HStack gap={2} align="center" wrap="wrap">
                              <CheckboxInput
                                label="In context"
                                size="sm"
                                value={!session.excluded}
                                isDisabled={togglingSessionId === session.id}
                                onChange={included => void handleToggleExcluded(projectName, session.id, included)}
                              />
                              <Button label="Open" size="sm" variant="ghost" onClick={() => onSelectSession(session.id)} />
                            </HStack>
                          }
                        />
                      );
                    })}
                  </List>
                )}
              </VStack>
            </Card>

            <Card>
              <VStack gap={2}>
                <Heading level={3}>Delete project</Heading>
                <Text type="supporting" color="secondary">{deleteProjectDescription(sessionsCount)}</Text>
                <HStack gap={2} hAlign="end" wrap="wrap">
                  {confirmDelete ? (
                    <>
                      <Text type="supporting">Delete {projectName}?</Text>
                      <Button label="Cancel" size="sm" variant="ghost" isDisabled={deletingProject} onClick={() => setConfirmDelete(false)} />
                      <Button
                        label="Delete"
                        size="sm"
                        variant="destructive"
                        isLoading={deletingProject}
                        onClick={() => void handleDeleteProject(projectName)}
                      />
                    </>
                  ) : (
                    <Button label="Delete project" size="sm" variant="secondary" onClick={() => setConfirmDelete(true)} />
                  )}
                </HStack>
              </VStack>
            </Card>
          </>
        )}

        {action && (
          <ProjectActionDialog
            action={action}
            onChanged={(project, renamedTo) => {
              onProjectChanged(project, renamedTo);
              if (renamedTo) {
                setMode({kind: 'detail', project: renamedTo});
              } else {
                setMode({kind: 'list'});
              }
              void loadProjects();
            }}
            onClose={() => setAction(undefined)}
          />
        )}
      </VStack>
    );
  }

  return (
    <VStack as="section" aria-label="Projects" className="standalone-projects" gap={3}>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <HStack gap={2} align="center">
          <Heading level={2}>Projects</Heading>
          <Badge label={projects.length} />
        </HStack>
        <HStack gap={2} align="center" wrap="wrap">
          {window.omgui.webAccess && <Button label="New project" size="sm" variant="primary" onClick={startNewProject} />}
          <Button label="Refresh" size="sm" variant="ghost" isLoading={listLoading} onClick={() => void loadProjects()} />
        </HStack>
      </HStack>

      <TextInput
        label="Search projects"
        isLabelHidden
        placeholder="Filter projects by name or folder…"
        value={query}
        width="100%"
        onChange={setQuery}
      />

      {listError && (
        <HStack gap={2} align="center" wrap="wrap">
          <ErrorNote>{listError}</ErrorNote>
          <Button label="Retry" size="sm" variant="secondary" onClick={() => void loadProjects()} />
        </HStack>
      )}

      {listLoading && projects.length === 0 ? (
        <Text role="status" type="supporting" color="secondary">Loading projects…</Text>
      ) : filteredProjects.length === 0 ? (
        <Text color="secondary">
          {query.trim() ? 'No matching projects.' : 'No projects yet.'}
        </Text>
      ) : (
        <List edge="flush" density="compact" hasDividers>
          {filteredProjects.map(project => {
            const isPinned = Boolean(projectPins?.has(project.name));
            return (
              <ListItem
                key={project.name}
                className="project-summary-row"
                label={
                  <HStack gap={2} align="center">
                    <Text weight="semibold">{project.name}</Text>
                    {isPinned && <Text type="supporting" color="secondary">Pinned</Text>}
                  </HStack>
                }
                description={formatProjectSummaryMeta(project, now)}
                endContent={
                  <HStack gap={1} align="center" wrap="wrap">
                    <Button label="Open" size="sm" variant="secondary" onClick={() => openProjectDetail(project.name)} />
                    <Button label="New chat" size="sm" variant="ghost" onClick={() => onNewInProject(project.name)} />
                    <Button
                      label={isPinned ? 'Unpin' : 'Pin'}
                      size="sm"
                      variant="ghost"
                      isDisabled={!projectPins}
                      onClick={() => void onPinProject(project.name, !isPinned)}
                    />
                    <Button label="Rename…" size="sm" variant="ghost" onClick={() => setAction({kind: 'rename', project: project.name})} />
                    <Button label="Delete…" size="sm" variant="ghost" onClick={() => setAction({kind: 'delete', project: project.name})} />
                  </HStack>
                }
              />
            );
          })}
        </List>
      )}

      {action && (
        <ProjectActionDialog
          action={action}
          onChanged={(project, renamedTo) => {
            onProjectChanged(project, renamedTo);
            void loadProjects();
          }}
          onClose={() => setAction(undefined)}
        />
      )}
    </VStack>
  );
}
