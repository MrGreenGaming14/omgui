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
  await expectPage(contents, 'a native Process Manager snapshot', ({paneRect, visible}, windows) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    const pressure = tile?.querySelector('section[aria-label="Memory pressure"]');
    return visible(pressure) && paneRect('process-manager')?.width > innerWidth * 0.9 &&
      (windows ? tile.innerText.includes('Protection active') && tile.innerText.includes('Memory limit hits:') &&
        tile.innerText.includes('Processes') && !/PSI|memory.high|soft limit|cgroup|Kernel OOM/.test(tile.innerText)
        : pressure.innerText.includes('Kernel OOM kills:') && /Protection (active|unavailable)/.test(tile.innerText)) &&
      tile.querySelector('section[aria-label="Rust sharing"]')?.innerText.includes('Servers:') &&
      !tile.innerText.includes('Could not read workload usage');
  }, process.platform === 'win32');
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
  const off = {state: 'off', reason: 'Fixture: no trusted workspace', executable: null,
    workspaces: [], servers: 0, consumers: 0, environmentOverride: false};
  let rust = off;
  const recentMemory = [
    {groupId: '25', sampledAtUnixMs: 1_700_000_000_000, exited: true, peakBytes: 9.5 * GiB,
      analyzerBytes: 8 * GiB, compilerBytes: GiB, agentBytes: 0.25 * GiB, otherBytes: 0.25 * GiB},
    {groupId: '2', sampledAtUnixMs: 1_700_000_002_000, exited: false, peakBytes: 2 * GiB,
      analyzerBytes: 0, compilerBytes: GiB, agentBytes: GiB, otherBytes: 0},
    {groupId: '1', sampledAtUnixMs: 1_700_000_001_000, exited: false, peakBytes: 1.5 * GiB,
      analyzerBytes: 0, compilerBytes: 0, agentBytes: GiB, otherBytes: 0.5 * GiB},
  ];
  let snapshot;
  let sampleSeq = 0;
  const channel = 'omgui:processManagerSnapshot';
  ipcMain.removeHandler(channel);
  ipcMain.handle(channel, () => snapshot);
  ipcMain.removeHandler('omgui:processManagerRustStatus');
  ipcMain.handle('omgui:processManagerRustStatus', () => rust);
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
  const terminal = {...groups[0], canStop: true, owner: {kind: 'terminal', terminalId: '1', label: 'Fixture terminal'},
    usage: {...groups[0].usage, memoryLimitHits: 2}};
  await refresh({...shadow, groups: [terminal], largestGroupId: '1', total: terminal.usage,
    pressure: {...pressure, cgroupHeadroomPct: null, lastReason: null}},
    'Private commit 2.0 GB · Working set 1.5 GB', '4 processes', 'Memory limit hits: 2');
  await expectPage(contents, 'Windows terminal controls', ({button}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    return button('Force Stop…', tile) && !button('Pause', tile) && !button('Resume', tile) && !tile.innerText.includes('PSI');
  });
  await refresh(shadow, 'Hold (shadow mode) · memory pressure would defer launches',
    'Queued: 0', 'Shadow would have deferred: 2', 'Fixture: no trusted workspace', 'Cargo build scripts');
  rust = {...off, state: 'active', reason: 'Fixture: one analyzer shared by two sessions (synthetic)',
    executable: '/fixture/toolchain/bin/rust-analyzer', workspaces: ['/fixture/checkout'], servers: 1, consumers: 2};
  const hold = {
    ...shadow,
    recentMemory,
    pressure: {...pressure, enforce: true},
    admission: {delegates: 2, launchReviews: 1, jamAgents: 1, jamPrograms: 1, recovering: true, shadowWouldDefer: 0},
  };
  await refresh(hold, 'Hold · queuing new background launches',
    'Queued: 5 · Delegates 2 · Launch reviews 1 · Jam agents 1 · Jam programs 1',
    'Largest cgroup charge: Fixture build (all readings synthetic) · 6.0 GB (75.0% of shared charge)',
    'memory.current 8.0 GB · Adaptive memory.high 7.5 GB', 'adaptive safety limit 10.0 GB',
    'Swap current 1.9 GB · Swap limit 2.0 GB', 'Servers: 1 · Consumers: 2',
    'Group #25 · Exited · 9.5 GB RSS', 'Group #2 · Active · 2.0 GB RSS',
    'Analyzer 8.0 GB · Compiler 1.0 GB · Agent 256.0 MB · Other 256.0 MB',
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
  await expectPage(contents, 'reviewable Rust trust and compact memory history', ({button, ready}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    return ready(button('Trust workspace…', tile)) && ready(button('Revoke trust for /fixture/checkout', tile)) &&
      ready(button('Show all 3', tile)) && !tile.innerText.includes('Group #1 · Active');
  });
  await clickButton(contents, 'Show all 3', {pane: 'process-manager'});
  const details = await expectPage(contents, 'expanded memory classes and sharing without horizontal overflow', async ({visible}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    const sharing = tile?.querySelector('section[aria-label="Rust sharing"]');
    const history = tile?.querySelector('section[aria-label="Recent memory peaks"]');
    if (!visible(sharing) || !history?.innerText.includes('Group #1 · Active · 1.5 GB RSS')) return null;
    history.scrollIntoView({block: 'end', behavior: 'instant'});
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const {left, top, right} = sharing.getBoundingClientRect();
    const {bottom} = history.getBoundingClientRect();
    if (sharing.scrollWidth > sharing.clientWidth || history.scrollWidth > history.clientWidth ||
        top < tile.getBoundingClientRect().top || bottom > innerHeight) return null;
    const x = Math.ceil(left), y = Math.ceil(top);
    return {x, y, width: Math.floor(right) - x, height: Math.floor(bottom) - y};
  });
  await screenshot(contents, 'sharing-fixture', details);

  rust = {...rust, state: 'ready', reason: 'Fixture: waiting for an eligible request', servers: 0, consumers: 0};
  await refresh({
    ...hold,
    pressure: {...hold.pressure, state: 'watch', lastReason: 'recovered', memoryHighDelta: 0,
      memorySomeAvg10Pct: 0, memoryFullAvg10Pct: 0, swapCurrentBytes: 0, swapMaxBytes: 0},
    admission: {...hold.admission, delegates: 1},
  }, 'Recovering · resuming queued background launches gradually', 'Queued: 4', 'Ready · no active route',
    'omgui cgroup PSI avg10 · some 0.00% · full 0.00%',
    'Since last pressure sample: +0', 'Swap current 0 B · Swap limit 0 B');

  rust = {...rust, state: 'unavailable', reason: 'Fixture: analyzer start refused under pressure', environmentOverride: true};
  await refresh({
    ...hold,
    recentMemory: [recentMemory[0]],
    protection: {kind: 'unavailable', reason: 'Fixture: workload budget unavailable'},
    pressure: {...hold.pressure, available: false, state: 'normal', lastReason: null,
      psiScope: null, memorySomeAvg10Pct: null, memoryFullAvg10Pct: null,
      memoryHighBytes: null, memoryCurrentBytes: null, swapCurrentBytes: null, swapMaxBytes: null,
      memoryHighEvents: null, memoryHighDelta: null, oomKillCount: null, hostHeadroomPct: null, cgroupHeadroomPct: null},
    admission: null, largestGroupId: null, groups: [],
    total: {tasks: 0, memory: 0, resident: 0, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
  }, 'Protection unavailable', 'Memory pressure unavailable', 'Launch queue unavailable',
    'memory.current — · Adaptive memory.high unlimited or unavailable', 'Swap current — · Swap limit unlimited or unavailable',
    'Fixture: analyzer start refused under pressure', 'Group #25 · Exited · 9.5 GB RSS',
    'Memory PSI avg10 · some — · full —', 'memory.high events: — · Since last pressure sample: — · Kernel OOM kills: —');
  await expectPage(contents, 'override disables trust without hiding revocation or exited samples', ({visible, button, ready}) => {
    const tile = document.querySelector('section[aria-label="Process Manager"]');
    const trust = button('Trust workspace…', tile);
    return visible(tile) && visible(trust) && !ready(trust) && ready(button('Revoke trust for /fixture/checkout', tile)) &&
      !tile.querySelector('section[aria-label="Shared local budget"], section[aria-label="Managed workloads"]');
  });
}
