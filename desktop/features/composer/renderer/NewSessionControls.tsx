import {useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {harnessNames} from '../../../ui/harnessNames';
import {FolderIcon} from '../../../ui/SidebarIcons';
import {harnessRecovery} from './harnessRecovery';
import {harnessConfigLocation} from './platform';
import type {useDraftLaunch} from './useDraftLaunch';
import {useComposer} from './composerContext';

function HarnessPicker({harness, harnesses, harnessCheck, loadFailed, starting, chooseHarness, retryHarnesses}: ReturnType<typeof useDraftLaunch>) {
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const recovery = useMemo(() => harnesses && harnessRecovery(harnesses), [harnesses]);
  const options = useMemo(() => harnesses?.map(({id, unavailableReason, deferred}) => {
    const deferredRow = deferred === true;
    const check = harnessCheck?.id === id ? harnessCheck : undefined;
    return {
      value: id,
      label: harnessNames[id] ?? id,
      disabled: !deferredRow && unavailableReason !== null,
      description: deferredRow
        ? check?.status === 'checking' ? 'Checking…' : check?.status === 'failed' ? 'Check failed — select to retry' : 'Check on selection'
        : unavailableReason === null ? undefined : 'Unavailable',
    };
  }), [harnesses, harnessCheck]);
  const checking = harnesses === null && !loadFailed;
  const status = loadFailed ? 'Could not check harnesses.' : checking ? 'Checking harnesses…' : 'No harnesses available.';
  const recoveryRows = recoveryOpen && recovery?.size ? [...recovery] : null;
  const probeFailure = harnessCheck?.status === 'failed' ? harnessCheck : undefined;
  const probeLabel = probeFailure ? harnessNames[probeFailure.id] ?? probeFailure.id : '';
  const hasChoices = Boolean(options?.some(option => !option.disabled));

  return (
    <>
      {options?.length ? (
        <Selector label="Harness" isLabelHidden size="sm" variant="secondary" placement="below"
          containerClassName="composer-harness" options={options} value={harness} isDisabled={starting || !hasChoices}
          placeholder="No available harness" onChange={chooseHarness} />
      ) : (
        <Text role="status" type="supporting" color="secondary" className={loadFailed ? 'harness-warning' : undefined}>{status}</Text>
      )}
      {(recovery?.size || probeFailure || recoveryOpen) ? (
        <Button label="Harness recovery" tooltip="Harness recovery" variant="ghost" size="sm" isIconOnly={Boolean(harness)}
          aria-haspopup="dialog" icon={<Icon icon="warning" size="sm" />} onClick={() => setRecoveryOpen(true)} />
      ) : !options?.length && !checking && (
        <Button label="Retry harnesses" variant="ghost" size="sm" isDisabled={starting} onClick={retryHarnesses} />
      )}
      {recoveryOpen && (
        <Dialog isOpen onOpenChange={setRecoveryOpen} width="min(90vw, 32rem)">
          <DialogHeader title="Harness recovery" onOpenChange={setRecoveryOpen} />
          <VStack gap={3} paddingBlockStart={3} hAlign="start">
            <Button label="Retry harnesses" size="sm" isLoading={checking} isDisabled={starting} onClick={retryHarnesses} />
            {recoveryRows && (
              <>
                <VStack as="ul" gap={2} className="harness-recovery-list">
                  {recoveryRows.map(([id, {label, reason, action, executableKey}]) => (
                    <VStack as="li" key={id} gap={1}>
                      <Text weight="semibold">{label}</Text>
                      <Text as="p" type="supporting" wordBreak="break-word">{reason}</Text>
                      <Text as="p" type="supporting" color="secondary" wordBreak="break-word">{action}{executableKey &&
                        <> TOML key: <code>{executableKey}</code> under <code>[harness.executables]</code>.</>}</Text>
                    </VStack>
                  ))}
                </VStack>
                {recoveryRows.some(([, row]) => row.executableKey) && (
                  <Text as="p" type="supporting" color="secondary" wordBreak="break-word">
                    {harnessConfigLocation(navigator.platform)} Under <code>[harness.executables]</code>, set the key
                    listed for your harness to its quoted absolute path, or remove the key to use PATH.
                    If creating the file, put <code>version = 1</code> at the top.
                  </Text>
                )}
                <Text as="p" type="supporting" color="secondary">
                  Relaunch OMGUI if you changed PATH itself. Detection does not check model setup or provider sign-in.
                </Text>
              </>
            )}
            {probeFailure && (
              <VStack as="ul" gap={2} className="harness-recovery-list">
                <VStack as="li" gap={1}>
                  <Text weight="semibold">{probeLabel}</Text>
                  <Text as="p" type="supporting" wordBreak="break-word">
                    Could not check {probeLabel} availability.{probeFailure.message ? ` ${probeFailure.message}` : ''}
                  </Text>
                  <Text as="p" type="supporting" color="secondary" wordBreak="break-word">
                    Select {probeLabel} in the harness picker to try again, or use Retry harnesses.
                  </Text>
                  <HStack hAlign="start">
                    <Button label={`Check ${probeLabel} again`} size="sm" variant="secondary" isDisabled={starting}
                      onClick={() => { setRecoveryOpen(false); chooseHarness(probeFailure.id); }} />
                  </HStack>
                </VStack>
              </VStack>
            )}
            {!recoveryRows && !probeFailure && (
              <Text role="status" type="supporting" color="secondary">
                {options?.length
                  ? harnesses?.some(row => row.deferred === true)
                    ? 'Choose a deferred harness in the picker to check its availability.'
                    : 'All harnesses are available.'
                  : status}
              </Text>
            )}
          </VStack>
        </Dialog>
      )}
    </>
  );
}

export function NewSessionControls({mobile}: {mobile?: boolean}) {
  const {newSession, project, openProjects} = useComposer();
  return <>
    <HarnessPicker {...newSession} />
    {mobile ? <Button label={project || 'Choose project'} icon={<Icon icon={FolderIcon} size="sm" />} variant="secondary"
      isDisabled={newSession.starting} onClick={openProjects} /> : <>
      <Button label="Projects" size="sm" variant="ghost" icon={<Icon icon={FolderIcon} size="sm" />}
        isDisabled={newSession.starting} onClick={openProjects} />
      <Button label="Start session" tooltip="Start without sending your draft" variant="ghost" size="sm"
        isDisabled={!newSession.readiness.ready && !newSession.starting} isLoading={newSession.starting} onClick={() => newSession.start(false)} />
    </>}
  </>;
}
