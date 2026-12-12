import {useEffect, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {ProfileLayout} from '../shared/profiles';
import {copyProfileName} from './profilesModel';
import {profilesStore, useProfiles} from './profilesStore';
import type {Tile} from './tiling/model';
import './profiles.css';

interface ProfilesPanelProps {
  shown: boolean;
  /** Makes `slug` active and applies its layout and appearance. */
  switchProfile: (slug: string) => Promise<void>;
  applyLayout: (layout: ProfileLayout) => void;
  currentLayout: () => ProfileLayout | undefined;
  openTile: (tile: Tile) => void;
  openTemplates: (name: string) => void;
  toggleLayoutLock: () => void;
}

/** The Rust Profiles tile: list, switch, copy, rename, delete, import and export profiles. */
export function ProfilesPanel({shown, switchProfile, applyLayout, currentLayout, openTile, openTemplates, toggleLayoutLock}: ProfilesPanelProps) {
  const {snapshot, error: loadError, loading} = useProfiles();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const [newName, setNewName] = useState('');
  const [renaming, setRenaming] = useState<{slug: string; draft: string}>();
  const [deleting, setDeleting] = useState<string>();
  const [imported, setImported] = useState<string>();

  useEffect(() => {
    if (shown) void profilesStore().refresh();
  }, [shown]);

  const mutate = async (work: () => Promise<string | undefined>) => {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setNotice(undefined);
    try {
      setNotice(await work());
    } catch (cause) {
      setError(cause instanceof Error && cause.message ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const nameOf = (slug: string) => snapshot?.profiles.find(row => row.slug === slug)?.name ?? slug;

  const switchTo = (slug: string) => void mutate(async () => {
    await switchProfile(slug);
    if (imported === slug) setImported(undefined);
    return `Switched to profile ${nameOf(slug)}.`;
  });

  // Copies of the active profile take the current Electron layout, like the Rust app's live snapshot.
  const create = (source: string, chatFirst: boolean, name?: string) => void mutate(async () => {
    const layout = !chatFirst && source === snapshot?.activeSlug ? currentLayout() : undefined;
    const result = await window.omgui.profilesCreate({
      name: name?.trim() || (chatFirst ? `${nameOf(source)} Chat-first Preview` : copyProfileName(snapshot?.profiles ?? [], source)),
      sourceSlug: source,
      chatFirstPreview: chatFirst,
      ...(layout ? {layout} : {}),
    });
    profilesStore().set(result.snapshot);
    if (name !== undefined) setNewName('');
    return `Created profile ${result.createdSlug}${chatFirst ? ' — select Switch to try it' : ''}.`;
  });

  const rename = () => {
    const target = renaming;
    if (!target?.draft.trim()) return;
    void mutate(async () => {
      profilesStore().set(await window.omgui.profilesRename(target.slug, target.draft.trim()));
      setRenaming(undefined);
      return undefined;
    });
  };

  const remove = (slug: string) => void mutate(async () => {
    profilesStore().set(await window.omgui.profilesDelete(slug));
    setDeleting(undefined);
    return `Deleted profile ${slug}.`;
  });

  const importProfile = () => void mutate(async () => {
    const result = await window.omgui.profilesImport();
    if (!result) return undefined;
    profilesStore().set(result.snapshot);
    setImported(result.slug);
    return [`Imported profile ${result.slug}`, ...result.warnings].join('; ');
  });

  const exportProfile = (slug: string) => void mutate(async () => {
    const result = await window.omgui.profilesExport(slug);
    return result ? [`Exported profile ${slug} to ${result.path}`, ...result.warnings].join('; ') : undefined;
  });

  const saveLayout = () => {
    const layout = currentLayout();
    if (!layout) return;
    void mutate(async () => {
      profilesStore().set(await window.omgui.profilesSaveLayout(layout));
      return 'Saved the current layout to the active profile.';
    });
  };

  const active = snapshot?.active;
  const deletingRow = snapshot?.profiles.find(row => row.slug === deleting);

  return (
    <VStack as="section" aria-label="Profiles" className="profiles-tile" width="100%" height="100%" minHeight={0} gap={3}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <HStack gap={2} vAlign="center">
          <Heading level={2}>Profiles</Heading>
          {snapshot && <Badge label={snapshot.profiles.length} />}
        </HStack>
        <HStack gap={2} vAlign="center" wrap="wrap">
          <Button label="Export…" size="sm" variant="ghost" isDisabled={busy || !snapshot}
            onClick={() => snapshot && exportProfile(snapshot.activeSlug)} />
          <Button label="Import…" size="sm" variant="ghost" isDisabled={busy} onClick={importProfile} />
          <Button label="Open folder" size="sm" variant="ghost" isDisabled={busy || !active}
            onClick={() => void mutate(async () => { await window.omgui.profilesOpenFolder(); return undefined; })} />
          <Button label="Refresh" size="sm" variant="ghost" isLoading={loading} isDisabled={busy}
            onClick={() => void profilesStore().refresh()} />
        </HStack>
      </HStack>

      {(error || loadError) && <Banner status="error" container="section" role="alert" collapsible={false}
        title="Profile action failed" description={error ?? loadError} />}
      {snapshot?.activeError && <Banner status="warning" container="section" role="alert" collapsible={false}
        title={`Can't load profile ${snapshot.activeSlug}`} description={snapshot.activeError} />}
      {snapshot && snapshot.notices.length > 0 && <Banner status="warning" container="section" role="status" collapsible={false}
        title="Profile notices" description={snapshot.notices.join('; ')} />}
      {notice && <Banner status="info" container="section" role="status" collapsible={false} title={notice} />}
      {imported && snapshot?.activeSlug !== imported && (
        <Card className="profiles-card">
          <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
            <Text>Imported profile {imported}.</Text>
            <HStack gap={2}>
              <Button label="Switch now" size="sm" variant="secondary" isDisabled={busy} onClick={() => switchTo(imported)} />
              <Button label="Dismiss" size="sm" variant="ghost" onClick={() => setImported(undefined)} />
            </HStack>
          </HStack>
        </Card>
      )}

      {!snapshot ? (loading && <Spinner label="Loading profiles…" />) : (
        <>
          <List aria-label="Profiles" edge="flush" density="compact" hasDividers>
            {snapshot.profiles.map(row => (
              <ListItem key={row.slug} isSelected={row.isActive}
                label={renaming?.slug === row.slug ? (
                  <HStack gap={2} vAlign="center" wrap="wrap">
                    <TextInput label={`Name of ${row.name}`} isLabelHidden size="sm" value={renaming.draft} hasAutoFocus
                      isDisabled={busy} onChange={draft => setRenaming({slug: row.slug, draft})} onEnter={rename} />
                    <Button label="Save" size="sm" variant="primary" isDisabled={busy || !renaming.draft.trim()} onClick={rename} />
                    <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={() => setRenaming(undefined)} />
                  </HStack>
                ) : (
                  <HStack gap={2} vAlign="center" wrap="wrap">
                    <Text weight={row.isActive ? 'semibold' : undefined}>{row.name}</Text>
                    <Text type="code" color="secondary">{row.slug}</Text>
                    {row.isActive && <Badge label="Active" variant="success" />}
                  </HStack>
                )}
                endContent={renaming?.slug === row.slug ? undefined : (
                  <HStack gap={1} vAlign="center" wrap="wrap">
                    {!row.isActive && <Button label="Switch" size="sm" variant="secondary" isDisabled={busy} onClick={() => switchTo(row.slug)} />}
                    <Button label="Duplicate" size="sm" variant="ghost" isDisabled={busy} onClick={() => create(row.slug, false)} />
                    <Button label="Make chat-first preview" size="sm" variant="ghost" isDisabled={busy} onClick={() => create(row.slug, true)} />
                    <Button label="Rename" size="sm" variant="ghost" isDisabled={busy}
                      onClick={() => setRenaming({slug: row.slug, draft: row.name})} />
                    {!row.isActive && snapshot.profiles.length > 1 &&
                      <Button label="Delete" size="sm" variant="ghost" isDisabled={busy} onClick={() => setDeleting(row.slug)} />}
                  </HStack>
                )} />
            ))}
          </List>

          <Card className="profiles-card">
            <VStack gap={2}>
              <Heading level={3}>New profile</Heading>
              <HStack gap={2} vAlign="end" wrap="wrap">
                <TextInput label="Profile name" placeholder="Profile name…" size="sm" value={newName} isDisabled={busy}
                  onChange={setNewName} onEnter={() => create(snapshot.activeSlug, false, newName)} />
                <Button label="New from current" size="sm" variant="primary" isDisabled={busy}
                  onClick={() => create(snapshot.activeSlug, false, newName)} />
                <Button label="Layout templates" size="sm" isDisabled={busy || !active} onClick={() => openTemplates(newName)} />
              </HStack>
            </VStack>
          </Card>

          <Card className="profiles-card">
            <VStack gap={2}>
              <Heading level={3}>Workspace layout</Heading>
              <Text type="supporting" color="secondary">
                Switching applies the profile’s layout and appearance. Save the current layout to keep tile changes in this profile.
              </Text>
              <HStack gap={2} wrap="wrap">
                <Button label="Save current layout" size="sm" variant="secondary" isDisabled={busy || !active} onClick={saveLayout} />
                <Button label="Apply saved layout" size="sm" variant="ghost" isDisabled={busy || !active}
                  onClick={() => { if (active) applyLayout(active.layout); }} />
                <Button label="Lock or unlock layout" size="sm" variant="ghost" onClick={toggleLayoutLock} />
                <Button label="Appearance…" size="sm" variant="ghost" onClick={() => openTile('appearance')} />
                <Button label="Custom buttons…" size="sm" variant="ghost" onClick={() => openTile('buttons')} />
              </HStack>
            </VStack>
          </Card>
        </>
      )}

      {deletingRow && (
        <Dialog aria-label="Delete profile" isOpen width="min(90vw, 26rem)"
          onOpenChange={open => { if (!open && !busy) setDeleting(undefined); }}>
          <VStack gap={3}>
            <DialogHeader title="Delete profile" onOpenChange={open => { if (!open && !busy) setDeleting(undefined); }} />
            <Text as="p">Delete profile {deletingRow.name}?</Text>
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={() => setDeleting(undefined)} />
              <Button label="Delete" size="sm" variant="destructive" isLoading={busy} onClick={() => remove(deletingRow.slug)} />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </VStack>
  );
}
