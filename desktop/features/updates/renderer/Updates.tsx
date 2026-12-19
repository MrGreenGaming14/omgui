import {client} from './client';
import {useEffect, useSyncExternalStore} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import {RadioList, RadioListItem} from '@astryxdesign/core/RadioList';
import {isManagedUpdateProduct, updateCount} from '../shared/updates';
import type {UpdateProduct} from '../shared/api';
import {createUpdatesStore} from './updatesState';
import type {UpdatesButtonProps} from './api';
import './updates.css';

const store = createUpdatesStore(client);

export function UpdatesButton({onOpen}: UpdatesButtonProps) {
  const {overview} = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const count = overview ? updateCount(overview.products) : 0;
  return <Button label="Updates" aria-label="Updates"
    aria-description={count > 0 ? `${count} ${count === 1 ? 'update' : 'updates'} available` : undefined}
    className="updates-button" size="sm" variant="ghost" icon={<Icon icon="arrowUp" color="secondary" />}
    endContent={count > 0 ? <Badge label={count} variant="warning" className="updates-count" aria-hidden /> : undefined}
    onClick={onOpen} />;
}

function ProductCard({product, busy, previousAppVersion, restoredAppVersion}: {
  product: UpdateProduct; busy: boolean; previousAppVersion: string | null; restoredAppVersion: string | null;
}) {
  const {id, current, offered, newest, label, action, held, gateReport, blocked, error} = product;
  const available = current && offered;
  const restore = id === 'app' && !blocked && previousAppVersion ? () => {
    void store.run(`Restoring ${label} ${previousAppVersion} and restarting…`, api => api.updatesRestoreApp(previousAppVersion));
  } : undefined;
  const update = isManagedUpdateProduct(id) && offered && action ? () => {
    if (action === 'download') {
      void store.run(`Downloading ${label} ${offered}…`, api => api.updatesDownload(id, offered));
    } else {
      void store.run(id === 'app' ? `Verifying ${label} ${offered} before restart…` : `Checking and installing ${label} ${offered}…`, api => api.updatesInstall(id, offered));
    }
  } : undefined;
  return (
    <Card>
      <article className="updates-product" aria-label={label}>
        <HStack gap={2} align="center" justify="between" wrap="wrap">
          <Heading level={3}>{label}</Heading>
          {update && <Button size="sm" variant="secondary" isDisabled={busy} onClick={update}
            label={action === 'download' ? `Download ${offered}` : id === 'app' ? `Install ${offered} and restart` : held ? `Retry checks and install ${offered}` : `Check and install ${offered}`} />}
        </HStack>
        <Text as="p" type="supporting" color="secondary">
          Current: {current ?? 'Not detected'}{newest !== null && <> · Latest: {newest}</>}
        </Text>
        {available && <Text as="p" className="updates-offer">
          {held === offered ? `Update ${offered} held by compatibility checks` :
            action === 'install' ? `${offered} downloaded; ${id === 'app' ? 'ready to install and restart' : 'ready for compatibility checks'}` : `Update available: ${offered}`}
        </Text>}
        {error && <Text as="p" type="supporting" className="updates-error">{error}</Text>}
        {!error && !available && current && <Text as="p" type="supporting" color="secondary">
          {product.lastCheckUnix === null ? 'Not checked yet' : 'Up to date'}
        </Text>}
        {blocked && <Text as="p" type="supporting" color="secondary">{blocked}</Text>}
        {id === 'app' && !blocked && <section className="updates-restore" aria-label="Restore previous version">
          {restoredAppVersion ? <Text as="p" type="supporting">
            Oh My GUI {restoredAppVersion} is selected. Quit and reopen the desktop to finish restoring it.
          </Text> : previousAppVersion ? <>
            <Text as="p" weight="semibold">Restore previous managed version: {previousAppVersion}</Text>
            <Text as="p" type="supporting" color="secondary">Restore this verified build and restart if the current version is not working.</Text>
            <Button size="sm" variant="secondary" isDisabled={busy} onClick={restore}
              label={`Restore ${previousAppVersion} and restart`} />
          </> : <Text as="p" type="supporting" color="secondary">
            No previous managed version to restore. Only a verified Oh My GUI build installed by the updater has a managed predecessor; a first install or a standalone executable has none.
          </Text>}
        </section>}
        <details>
          <summary>Details</summary>
          <dl className="updates-facts">
            <dt>Feed</dt><dd>{product.source}</dd>
            <dt>In use</dt><dd>{product.installed}</dd>
            {product.lastCheckUnix !== null && <><dt>Last checked</dt><dd>{new Date(product.lastCheckUnix * 1_000).toLocaleString()}</dd></>}
            {product.staged.length > 0 && <><dt>Downloaded</dt><dd>{product.staged.join(', ')}</dd></>}
          </dl>
          {gateReport && <section className="updates-report">
            <Text weight="semibold" as="p">Compatibility checks: {gateReport.from} → {gateReport.to}</Text>
            <ul>
              {gateReport.checks.map(({label, verdict, details}) => <li key={label}>
                <strong>{label}</strong>: {verdict === 'pass' ? 'Passed' : verdict === 'harmful' ? 'Harmful' : 'Could not run'}
                {details.length > 0 && <pre>{details.join('\n')}</pre>}
              </li>)}
            </ul>
          </section>}
          {product.changelog.trim() !== '' && <section className="updates-report">
            <Text weight="semibold" as="p">Release notes</Text>
            <pre>{product.changelog}</pre>
          </section>}
        </details>
      </article>
    </Card>
  );
}

export function UpdatesPanel() {
  useEffect(() => { store.activate(); }, []);
  const {overview, pending, error} = useSyncExternalStore(store.subscribe, store.getSnapshot);
  return (
    <section className="updates-panel" aria-label="Software updates">
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <Heading level={2}>Updates</Heading>
        <Button label="Check all" size="sm" variant="secondary" isDisabled={pending !== null} onClick={() => void store.check()} />
      </HStack>
      <Text as="p" color="secondary">Download a desktop update, then install and restart when ready. Harness updates install side by side for new sessions.</Text>
      {pending && <Text as="p" role="status" type="supporting">{pending}</Text>}
      {error && <Text as="p" role="alert" type="supporting" className="updates-error">{error}</Text>}
      {overview && <>
        <RadioList label="App release channel" value={overview.channel} isDisabled={pending !== null}
          onChange={channel => {
            if ((channel === 'stable' || channel === 'nightly') && channel !== overview.channel) {
              void store.run('Changing app release channel…', api => api.updatesSetChannel(channel));
            }
          }}>
          <RadioListItem value="stable" label="Stable" />
          <RadioListItem value="nightly" label="Nightly" />
        </RadioList>
        {overview.warnings.map(warning => <Text key={warning} as="p" type="supporting" className="updates-error">{warning}</Text>)}
        <section className="updates-products" aria-label="Products">
          {overview.products.map(product => <ProductCard key={product.id} product={product} busy={pending !== null}
            previousAppVersion={overview.previousAppVersion} restoredAppVersion={overview.restoredAppVersion} />)}
        </section>
        {overview.githubRequestsLeft !== null && <Text as="p" type="supporting" color="secondary">
          GitHub API: {overview.githubRequestsLeft} requests remaining
        </Text>}
      </>}
    </section>
  );
}
