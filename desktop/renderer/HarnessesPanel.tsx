import {useCallback, useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {HarnessesOverview} from '../shared/sessionActivity';
import {harnessStatusPresentation, toneClassName} from './sessionActivityModel';
import './sessionActivity.css';

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

export const DEFAULT_HARNESS_CHANGED_EVENT = 'omgui-default-harness-changed';

export function HarnessesPanel({shown}: {shown: boolean}) {
  const [overview, setOverview] = useState<HarnessesOverview>();
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string>();
  const [error, setError] = useState<string>();

  const load = useCallback(async () => {
    setLoading(true);
    setError(undefined);
    try {
      const next = await window.omgui.harnessesOverview();
      setOverview(next);
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!shown) return;
    void load();
  }, [shown, load]);

  const setDefault = async (id: string) => {
    setBusyId(id);
    setError(undefined);
    try {
      const next = await window.omgui.harnessesSetDefault(id);
      setOverview(next);
      window.dispatchEvent(new CustomEvent(DEFAULT_HARNESS_CHANGED_EVENT, {detail: next.defaultId}));
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setBusyId(undefined);
    }
  };

  const changeExecutable = async (id: string, change: 'choose' | 'reset') => {
    setBusyId(id);
    setError(undefined);
    try {
      const next = change === 'choose'
        ? await window.omgui.harnessesChooseExecutable(id)
        : await window.omgui.harnessesResetExecutable(id);
      setOverview(next);
      window.dispatchEvent(new CustomEvent(DEFAULT_HARNESS_CHANGED_EVENT, {detail: next.defaultId}));
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setBusyId(undefined);
    }
  };

  return (
    <section className="activity-tile" aria-label="Harnesses">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Harnesses</Heading>
        <Button
          size="sm"
          variant="secondary"
          label={loading ? 'Rechecking…' : 'Recheck'}
          isDisabled={loading || Boolean(busyId)}
          onClick={() => void load()}
        />
      </HStack>

      {error && (
        <Text type="supporting" role="alert" className="activity-error">
          {error}
        </Text>
      )}

      {!overview && loading ? (
        <Spinner label="Checking installed harnesses…" />
      ) : !overview ? (
        <Text color="secondary">Harness diagnostics unavailable.</Text>
      ) : (
        <VStack gap={2} className="harness-list">
          {overview.harnesses.map(harness => {
            const status = harnessStatusPresentation(harness.status);
            const busy = busyId === harness.id || loading;

            return (
              <Card
                key={harness.id}
                className="harness-card"
                data-default={harness.isDefault ? 'true' : undefined}
              >
                <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
                  <HStack gap={2} wrap="wrap" vAlign="center">
                    <Text weight="semibold">{harness.label}</Text>
                    <Text type="code" color="secondary">
                      {harness.id}
                    </Text>
                    <Text type="supporting" className={toneClassName(status.tone)}>
                      {status.label}
                    </Text>
                    {harness.version && (
                      <Text type="supporting" color="secondary">
                        {harness.version}
                      </Text>
                    )}
                  </HStack>

                  {harness.isDefault ? (
                    <Text type="supporting" className="activity-tone-accent">
                      New sessions
                    </Text>
                  ) : (
                    <Button
                      size="sm"
                      variant="secondary"
                      label={busyId === harness.id ? 'Updating…' : 'Use'}
                      isDisabled={busy}
                      onClick={() => void setDefault(harness.id)}
                    />
                  )}
                </HStack>

                {harness.detail && (
                  <Text type="supporting" color="secondary" className="harness-diagnostic">
                    {harness.detail}
                  </Text>
                )}

                {harness.executable && (
                  <Text type="code" color="secondary" className="harness-diagnostic">
                    Path: {harness.executable}
                  </Text>
                )}

                {harness.recoveryHint && (
                  <Text type="supporting" className="activity-tone-warn harness-diagnostic">
                    {harness.recoveryHint}
                  </Text>
                )}

                {!harness.serverUrl && (
                  <HStack gap={2} wrap="wrap" vAlign="center">
                    <Button
                      size="sm"
                      variant="secondary"
                      label="Choose program…"
                      tooltip={`Pick the ${harness.label} program instead of ${harness.program} on PATH`}
                      isDisabled={busy}
                      onClick={() => void changeExecutable(harness.id, 'choose')}
                    />
                    {harness.configured && (
                      <Button
                        size="sm"
                        variant="ghost"
                        label="Use default"
                        isDisabled={busy}
                        onClick={() => void changeExecutable(harness.id, 'reset')}
                      />
                    )}
                  </HStack>
                )}
              </Card>
            );
          })}
        </VStack>
      )}
    </section>
  );
}
