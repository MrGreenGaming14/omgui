import {client} from './client';
import {preview} from './workerHost';
import {useSlots} from './slots';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {useState, type FormEvent} from 'react';
import {
  MAX_USER_TILE_SOURCE_BYTES, MAX_USER_TILE_TITLE_BYTES, tilePermissions,
  type UnavailableUserTile, type UserTileDef, type UserTileInput,
} from '../shared/api';
import {UserTilePreview} from './UserTile';
import {userTileStarters} from './userTileTemplates';
import './userTile.css';

type Entry = {mode: 'create'} | {mode: 'edit'; id: string};
type Screen = {mode: 'manage'} | {mode: 'create'} | {mode: 'edit'; draft: UserTileInput; isNew: boolean};

function edit(input: UserTileInput | UserTileDef, isNew = false): Screen {
  const {id, title, source, sessionRead} = input;
  const permissions = 'manifest' in input ? input.manifest.permissions : [];
  return {mode: 'edit', draft: {id, title, source, sessionRead, permissions}, isNew};
}

function initialScreen(initial: Entry | undefined, definitions: UserTileDef[]): Screen {
  if (initial?.mode === 'create') return initial;
  const definition = initial && definitions.find(tile => tile.id === initial.id);
  return definition ? edit(definition) : {mode: 'manage'};
}

const utf8 = new TextEncoder();

function validate({title, source}: UserTileInput): string | null {
  if (!title) return 'Enter a title.';
  if (utf8.encode(title).length > MAX_USER_TILE_TITLE_BYTES) {
    return `Title must be ${MAX_USER_TILE_TITLE_BYTES} UTF-8 bytes or fewer.`;
  }
  if (!source.trim()) return 'Enter TypeScript or JavaScript source.';
  if (utf8.encode(source).length > MAX_USER_TILE_SOURCE_BYTES) {
    return `TypeScript or JavaScript source must be ${MAX_USER_TILE_SOURCE_BYTES.toLocaleString()} UTF-8 bytes or fewer.`;
  }
  return null;
}

export function UserTileAuthor({definitions, unavailable, catalogNotices, initial, onClose, onChanged}: {
  definitions: UserTileDef[];
  unavailable: UnavailableUserTile[];
  catalogNotices: string[];
  initial?: Entry;
  onClose: () => void;
  onChanged: () => Promise<void>;
}) {
  const {GrantPrompt} = useSlots();
  const [screen, setScreen] = useState<Screen>(() => initialScreen(initial, definitions));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const draft = screen.mode === 'edit' ? screen.draft : null;
  const saved = draft && definitions.find(tile => tile.id === draft.id);
  const legacy = saved?.outdated && saved.source === draft?.source;
  const isExisting = screen.mode === 'edit' && !screen.isNew;
  const isUnavailable = isExisting && !saved;
  const missing = isUnavailable && draft && unavailable.find(tile => tile.id === draft.id);
  if (screen.mode === 'edit' && screen.isNew && saved) setScreen({...screen, isNew: false});
  const unsaved = draft && saved && (draft.title.trim() !== saved.title || draft.source !== saved.source ||
    draft.sessionRead !== saved.sessionRead || draft.permissions?.join(',') !== saved.manifest.permissions.join(','));

  function go(next: Screen) {
    setError(null);
    setNotice(null);
    setScreen(next);
  }

  function update(change: Partial<Omit<UserTileInput, 'id'>>) {
    if (draft && screen.mode === 'edit') go({...screen, draft: {...draft, ...change}});
  }

  async function refreshCatalog(change?: {run: () => Promise<void>; failure: string; success?: string}) {
    if (pending) return;
    setPending(true);
    setError(null);
    setNotice(null);
    let problem: string | null = null;
    if (change) {
      try {
        await change.run();
      } catch (cause) {
        problem = `${change.failure}: ${cause instanceof Error ? cause.message : String(cause)}`;
      }
    }
    try {
      await onChanged();
    } catch (cause) {
      const refresh = `Could not refresh user tiles: ${cause instanceof Error ? cause.message : String(cause)}`;
      problem = problem ? `${problem}\n${refresh}` : refresh;
    }
    setPending(false);
    if (problem) setError(problem);
    else if (change?.success) setNotice(change.success);
  }

  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!draft || isUnavailable || legacy || pending) return;
    const input = {...draft, title: draft.title.trim()};
    if (input.permissions?.join(',') === (saved?.manifest.permissions.join(',') ?? '')) delete input.permissions;
    const problem = validate(input);
    if (problem) {
      setNotice(null);
      setError(problem);
      return;
    }
    void refreshCatalog({run: async () => {
      await preview(input.source, input.sessionRead);
      await client().saveUserTile(input);
    }, failure: 'Could not save tile', success: 'Tile saved.'});
  }

  function permissions(allow: boolean) {
    if (!saved || unsaved) return;
    void refreshCatalog({
      run: () => client().userTilePermissions(saved.id, saved.revision, allow),
      failure: 'Could not change extension permissions',
    });
  }

  function grant() {
    if (!saved?.sessionRead || (unsaved && !saved.granted)) return;
    const allow = !saved.granted;
    void refreshCatalog({
      run: () => client().grantUserTile(saved.id, allow),
      failure: allow ? 'Could not grant session access' : 'Could not revoke session access',
    });
  }

  return (
    <Dialog aria-label="User tiles" isOpen onOpenChange={open => { if (!open && !pending) onClose(); }}
      purpose={pending ? 'required' : 'form'} width={draft ? 'min(94vw, 64rem)' : '45rem'} maxHeight="85dvh">
      <VStack className="user-tile-author" gap={3} aria-busy={pending}>
        {catalogNotices.length > 0 && <div className="user-tile-error" role="status">
          {catalogNotices.map((message, index) => <p key={index}>{message}</p>)}
        </div>}
        {screen.mode === 'manage' ? (
          <>
            <h2>User tiles</h2>
            <p>Write tiles in TypeScript or JavaScript. To open a copy of a saved tile, choose it from Add tile.</p>
            {error && <p className="user-tile-error" role="alert">{error}</p>}
            {definitions.length === 0 && unavailable.length === 0 ? <p>No user tiles yet.</p> : (
              <ul className="user-tile-author-list">
                {definitions.map(definition => (
                  <li key={definition.id}>
                    <Text>{definition.title}</Text>
                    <Button label={`Edit ${definition.title}`} size="sm" isDisabled={pending} onClick={() => go(edit(definition))} />
                  </li>
                ))}
                {unavailable.map(tile => (
                  <li key={tile.id}>
                    <VStack gap={1} align="start">
                      <Text>{tile.title}</Text>
                      <Text>Script missing. Restore <code style={{whiteSpace: 'pre-wrap'}}>{tile.scriptPath}</code> in this profile, then choose Reload tile catalog.</Text>
                    </VStack>
                  </li>
                ))}
              </ul>
            )}
            <HStack wrap="wrap" gap={2}>
              <Button label="Create tile" variant="primary" isDisabled={pending} onClick={() => go({mode: 'create'})} />
              <Button label="Reload tile catalog" isDisabled={pending} onClick={() => void refreshCatalog()} />
              <Button label="Close" variant="ghost" isDisabled={pending} onClick={onClose} />
            </HStack>
          </>
        ) : draft ? (
          <>
            <h2>{isExisting ? 'Edit tile' : 'New tile'}</h2>
            {saved?.outdated && <p role="status">Outdated tile. Replace the old source with TypeScript or JavaScript to recreate it.</p>}
            {isUnavailable && <p role="status">
              Your edits are still here. {missing ? <>
                Script missing. Restore <code style={{whiteSpace: 'pre-wrap'}}>{missing.scriptPath}</code> in this profile, then choose Reload tile catalog.
              </> : 'This tile is unavailable. Choose Reload tile catalog to try again.'}
            </p>}
            <div className="user-tile-edit">
              <form className="user-tile-author-form" onSubmit={save}>
                <label className="user-tile-field">Title
                  <input autoFocus autoComplete="off" value={draft.title} disabled={pending}
                    onChange={event => update({title: event.currentTarget.value})} />
                </label>
                <label className="user-tile-field">TypeScript or JavaScript source
                  <textarea className="user-tile-source" spellCheck={false} value={draft.source} disabled={pending}
                    onChange={event => update({source: event.currentTarget.value})} />
                </label>
                <label className="user-tile-check">
                  <input type="checkbox" checked={draft.sessionRead} disabled={pending}
                    onChange={event => update({sessionRead: event.currentTarget.checked})} />
                  Request read-only session access
                </label>
                <details>
                  <summary>Host permissions</summary>
                  <VStack gap={2} paddingBlockStart={2}>
                    {tilePermissions.map(([cap, label]) => (
                      <label key={cap} className="user-tile-check">
                        <input type="checkbox" disabled={pending} checked={draft.permissions?.includes(cap) ?? false}
                          onChange={event => update({permissions: event.currentTarget.checked
                            ? [...(draft.permissions ?? []), cap]
                            : draft.permissions?.filter(item => item !== cap)})} />
                        {label}
                      </label>
                    ))}
                  </VStack>
                  <p>Return host.call(method, params) in update’s effects. Read the reply in an effect_result event with the method as its ID.</p>
                </details>
                <p>Saving does not grant access. Changes to an approved tile require a new grant.</p>
                {draft.sessionRead && <p>While following a selected session, this tile can display data but its controls are read-only.</p>}
                {error && <p className="user-tile-error" role="alert">{error}</p>}
                {notice && <p role="status">{notice}</p>}
                <HStack wrap="wrap" gap={2}>
                  <Button type="submit" label="Save tile" variant="primary" isDisabled={pending || isUnavailable || legacy} />
                  {isExisting && <Button label="Reload tile catalog" isDisabled={pending} onClick={() => void refreshCatalog()} />}
                  <Button label="Back to user tiles" isDisabled={pending} onClick={() => go({mode: 'manage'})} />
                  <Button label="Close" variant="ghost" isDisabled={pending} onClick={onClose} />
                </HStack>
              </form>
              {!legacy && <UserTilePreview source={draft.source} sessionRead={draft.sessionRead} />}
            </div>
            {saved?.extension && saved.manifest.permissions.length > 0 && (
              <GrantPrompt state={saved.extension} busy={pending || !!unsaved}
                onGrant={() => permissions(true)} onRevoke={() => permissions(false)} />
            )}
            {saved?.sessionRead && (
              <VStack className="user-tile-permission" gap={2} align="start" paddingBlockStart={3}>
                <p>{saved.granted ? 'Session access granted.' : 'Session access not granted.'}</p>
                <Button label={saved.granted ? 'Revoke session access' : 'Grant session access'}
                  isDisabled={pending || (!saved.granted && !!unsaved)} onClick={grant} />
                {!saved.granted && unsaved && <p>Save your changes before granting access.</p>}
              </VStack>
            )}
          </>
        ) : (
          <>
            <h2>Create tile</h2>
            <p>Choose a starter, then edit its title and TypeScript or JavaScript source.</p>
            <ul className="user-tile-author-list user-tile-starters">
              {userTileStarters.map(({description, ...starter}) => (
                <li key={starter.title}>
                  <Button label={starter.title} onClick={() => go(edit({id: crypto.randomUUID(), ...starter}, true))} />
                  <p>{description}</p>
                </li>
              ))}
            </ul>
            <HStack wrap="wrap" gap={2}>
              <Button label="Back to user tiles" onClick={() => go({mode: 'manage'})} />
              <Button label="Close" variant="ghost" onClick={onClose} />
            </HStack>
          </>
        )}
      </VStack>
    </Dialog>
  );
}
