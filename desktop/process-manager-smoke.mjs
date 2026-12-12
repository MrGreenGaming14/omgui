// Check the real native snapshot first. Only this isolated smoke process then
// supplies fixed readings; it never launches or controls a managed workload.
const GiB = 1024 ** 3;

function fixtureGroup(id, label, memory, resident) {
  return {
    id, label, owner: {kind: 'job', label}, state: 'running', stateDetail: 'Running',
    paused: false, canInterrupt: false, canPause: false, canResume: false, canStop: false,
    usage: {tasks: 4, memory, resident, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
  };
}

export async function exerciseProcessManager(contents, ipcMain, {clickButton, expectPage, screenshot}) {
  async function captureSummary(variant, lastSectionLabel) {
    if (!process.env.OMGUI_SCREENSHOT) return;
    const rect = await expectPage(contents, `fully visible ${variant} pressure summary`, async ({visible}, label) => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const tile = document.querySelector('section[aria-label="Process Manager"]');
      const lastSection = tile?.querySelector(`section[aria-label="${label}"]`);
      if (!visible(tile) || !visible(lastSection) || tile.scrollTop) return null;
      const {left, top, right} = tile.getBoundingClientRect();
      const {bottom} = lastSection.getBoundingClientRect();
      if (top < 0 || bottom > innerHeight || left < 0 || right > innerWidth) return null;
      const x = Math.ceil(left);
      const y = Math.ceil(top);
      return {x, y, width: Math.floor(right) - x, height: Math.floor(bottom) - y};
    }, lastSectionLabel);
    await screenshot(contents, variant, rect);
  }

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Process Manager', 'menu');
  await clickButton(contents, 'Maximize pane', {pane: 'process-manager'});
  await expectPage(contents, 'a native Process Manager snapshot', ({paneRect, visible}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    const pressure = tile?.querySelector('section[aria-label="Memory pressure"]');
    return visible(pressure) && paneRect('process-manager')?.width > innerWidth * 0.9 &&
      pressure.innerText.includes('Kernel OOM kills:') && /Protection (active|unavailable)/.test(tile.innerText) &&
      !tile.innerText.includes('Could not read workload usage');
  });
  // Stop above the shared budget: its charge leader can name a real workload.
  await captureSummary('native', 'Memory pressure');

  // The higher-resident job is deliberately not the charge leader. Synthetic
  // inputs are identified in the captured summary itself, not a painted overlay.
  const groups = [
    fixtureGroup('1', 'Fixture review', 2 * GiB, 1.5 * GiB),
    fixtureGroup('2', 'Fixture build (all readings synthetic)', 6 * GiB, GiB),
  ];
  const pressure = {
    available: true, state: 'hold', enforce: false,
    hostHeadroomPct: 32, cgroupHeadroomPct: 20, psiScope: 'omgui',
    memorySomeAvg10Pct: 14.25, memoryFullAvg10Pct: 7.5,
    memoryCurrentBytes: 8 * GiB, memoryHighBytes: 7.5 * GiB, swapCurrentBytes: 1.875 * GiB, swapMaxBytes: 2 * GiB,
    memoryHighEvents: 512, memoryHighDelta: 80, oomKillCount: 0, lastReason: 'sustained_workload_reclaim',
  };
  const admission = {delegates: 0, launchReviews: 0, jamAgents: 0, jamPrograms: 0, recovering: false, shadowWouldDefer: 2};
  const shadow = {
    groups, pressure, admission, largestGroupId: '2',
    protection: {kind: 'active', limits: {tasks: 512, memoryHigh: 7.5 * GiB, memoryMax: 10 * GiB, cpuPercent: 400}},
    total: {...groups[0].usage, tasks: 8, memory: 8 * GiB, resident: 2.5 * GiB, memoryThrottles: 512},
  };
  let snapshot;
  let sampleSeq = 0;
  const channel = 'omgui:processManagerSnapshot';
  ipcMain.removeHandler(channel);
  ipcMain.handle(channel, () => snapshot);
  async function refresh(next, ...readings) {
    sampleSeq++;
    const sampledMs = sampleSeq * 2_000;
    const sampledAtUnixMs = 1_700_000_000_000 + sampledMs;
    snapshot = {...next, sampledMs, sampledAtUnixMs, pressure: {...next.pressure, sampleSeq, sampledAtUnixMs}};
    await clickButton(contents, 'Refresh', {pane: 'process-manager'});
    await expectPage(contents, readings.join(', '), ({visible}, expected) => {
      const tile = document.querySelector('section[aria-label="Process Manager"]');
      return visible(tile) && expected.every(text => tile.innerText.includes(text));
    }, readings);
  }
  await refresh(shadow, 'Hold (shadow mode) · memory pressure would defer launches',
    'Queued: 0', 'Shadow would have deferred: 2');
  const hold = {
    ...shadow,
    pressure: {...pressure, enforce: true},
    admission: {delegates: 2, launchReviews: 1, jamAgents: 1, jamPrograms: 1, recovering: true, shadowWouldDefer: 0},
  };
  await refresh(hold, 'Hold · queuing new background launches',
    'Queued: 5 · Delegates 2 · Launch reviews 1 · Jam agents 1 · Jam programs 1',
    'Largest cgroup charge: Fixture build (all readings synthetic) · 6.0 GB (75.0% of shared charge)',
    'memory.current 8.0 GB · memory.high 7.5 GB', 'Swap current 1.9 GB · Swap limit 2.0 GB',
    'omgui cgroup PSI avg10 · some 14.25% · full 7.50%', 'Last transition: Sustained workload reclaim',
    'memory.high events: 512 · Since last pressure sample: +80 · Kernel OOM kills: 0');
  await expectPage(contents, 'only the larger charged-memory workload marked as the leader', ({visible}) => {
    const workloads = document.querySelector('section[aria-label="Managed workloads"]');
    const rows = [...(workloads?.querySelectorAll('li') ?? [])].filter(visible);
    const build = rows.find(row => row.innerText.includes('Fixture build'));
    const review = rows.find(row => row.innerText.includes('Fixture review'));
    return build?.innerText.includes('Largest charge') &&
      build.innerText.includes('Charged memory 6.0 GB · Anonymous resident 1.0 GB') &&
      review?.innerText.includes('Charged memory 2.0 GB · Anonymous resident 1.5 GB') &&
      !review.innerText.includes('Largest charge');
  });
  // The fixture label is visible above the crop boundary; group controls are below it.
  await captureSummary('fixture', 'Shared local budget');

  await refresh({
    ...hold,
    pressure: {...hold.pressure, state: 'watch', lastReason: 'recovered', memoryHighDelta: 0,
      memorySomeAvg10Pct: 0, memoryFullAvg10Pct: 0, swapCurrentBytes: 0, swapMaxBytes: 0},
    admission: {...hold.admission, delegates: 1},
  }, 'Recovering · resuming queued background launches gradually', 'Queued: 4',
    'omgui cgroup PSI avg10 · some 0.00% · full 0.00%',
    'Since last pressure sample: +0', 'Swap current 0 B · Swap limit 0 B');

  await refresh({
    ...hold,
    protection: {kind: 'unavailable', reason: 'Fixture: workload budget unavailable'},
    pressure: {...hold.pressure, available: false, state: 'normal', lastReason: null,
      psiScope: null, memorySomeAvg10Pct: null, memoryFullAvg10Pct: null,
      memoryHighBytes: null, memoryCurrentBytes: null, swapCurrentBytes: null, swapMaxBytes: null,
      memoryHighEvents: null, memoryHighDelta: null, oomKillCount: null, hostHeadroomPct: null, cgroupHeadroomPct: null},
    admission: null, largestGroupId: null, groups: [],
    total: {tasks: 0, memory: 0, resident: 0, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
  }, 'Protection unavailable', 'Memory pressure unavailable', 'Launch queue unavailable',
    'memory.current — · memory.high unlimited or unavailable', 'Swap current — · Swap limit unlimited or unavailable',
    'Memory PSI avg10 · some — · full —', 'memory.high events: — · Since last pressure sample: — · Kernel OOM kills: —');
  await expectPage(contents, 'no stale available budget or charge leader', ({visible}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    return visible(tile) && !tile.querySelector('section[aria-label="Shared local budget"], section[aria-label="Managed workloads"]');
  });
}
