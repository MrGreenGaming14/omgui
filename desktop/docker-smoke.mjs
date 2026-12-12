import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {promisify} from 'node:util';

const run = promisify(execFile);
const inventory = 'Docker containers';
const logs = 'Docker logs · api';
const shell = 'Docker exec · api';

// WebContents input can't reach Electron's native GTK dialog. Find the visible
// dialog transient for this test window and send real X11 keys to it. Never send
// keys to a different window, even if it happens to have the same title.
const approveOnX11 = String.raw`
import ctypes as c
import sys
import time

x11 = c.CDLL('libX11.so.6')
xtst = c.CDLL('libXtst.so.6')
P, W, I = c.c_void_p, c.c_ulong, c.c_int

def bind(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.restype = result
    fn.argtypes = args
    return fn

parent = int(sys.argv[1])
title = sys.argv[2].encode()
display = bind(x11, 'XOpenDisplay', P, c.c_char_p)(None)
if not display:
    sys.exit('Could not open the isolated Xvfb display')
root = bind(x11, 'XDefaultRootWindow', W, P)(display)
query = bind(x11, 'XQueryTree', I, P, W, c.POINTER(W), c.POINTER(W), c.POINTER(c.POINTER(W)), c.POINTER(c.c_uint))
transient = bind(x11, 'XGetTransientForHint', I, P, W, c.POINTER(W))
get_name = bind(x11, 'XFetchName', I, P, W, c.POINTER(c.c_char_p))
free = bind(x11, 'XFree', I, P)
# Ignore a stale XID if a Chromium popup disappears during the query.
handler_type = c.CFUNCTYPE(I, P, P)
handler = handler_type(lambda *_: 0)
bind(x11, 'XSetErrorHandler', P, handler_type)(handler)

def children(window):
    tree, count = c.POINTER(W)(), c.c_uint()
    if not query(display, window, c.byref(W()), c.byref(W()), c.byref(tree), c.byref(count)):
        return []
    try:
        return tree[:count.value]
    finally:
        if tree:
            free(tree)

def find(window):
    for child in children(window):
        owner = W()
        if transient(display, child, c.byref(owner)) and owner.value == parent:
            name = c.c_char_p()
            if get_name(display, child, c.byref(name)):
                matches = name.value == title
                free(name)
                if matches:
                    return child
        found = find(child)
        if found:
            return found
    return None

focus = bind(x11, 'XSetInputFocus', I, P, W, I, W)
focused = bind(x11, 'XGetInputFocus', I, P, c.POINTER(W), c.POINTER(I))
sync = bind(x11, 'XSync', I, P, I)
deadline = time.monotonic() + 4
while time.monotonic() < deadline:
    window = find(root)
    if window:
        active = W()
        focus(display, window, 2, 0)
        focused(display, c.byref(active), c.byref(I()))
        # XSetInputFocus succeeds only after GTK has mapped the dialog.
        if active.value == window:
            break
    time.sleep(.025)
else:
    sys.exit('The native Docker confirmation did not appear for the smoke window')

keysym = bind(x11, 'XStringToKeysym', W, c.c_char_p)
keycode = bind(x11, 'XKeysymToKeycode', c.c_ubyte, P, W)
fake_key = bind(xtst, 'XTestFakeKeyEvent', I, P, c.c_uint, I, W)
focused(display, c.byref(active), c.byref(I()))
if active.value != window:
    sys.exit('Native Docker confirmation lost focus')
for key in sys.argv[3:]:
    code = keycode(display, keysym(key.encode()))
    if not code or not fake_key(display, code, 1, 0) or not fake_key(display, code, 0, 0):
        sys.exit('Could not send ' + key + ' to the native Docker confirmation')
sync(display, 0)
`;

// Page observation only: inspect an actual frame or locate a real input
// coordinate in it. Canvas contents are never seeded or altered here.
function inspectFrame({visible}, name, {at, areas, differentFrom}) {
  const canvas = [...document.querySelectorAll('.surfaces-tile canvas')].find(element =>
    visible(element) && element.getAttribute('aria-label')?.startsWith(`${name},`) && element.width && element.height);
  if (!canvas) return null;
  if (at) {
    const {left, top, width, height} = canvas.getBoundingClientRect();
    const scale = Math.min(width / canvas.width, height / canvas.height);
    const x = Math.round(left + (width - canvas.width * scale) / 2 + at[0] * scale);
    const y = Math.round(top + (height - canvas.height * scale) / 2 + at[1] * scale);
    return document.elementFromPoint(x, y) === canvas ? {x, y} : null;
  }
  const context = canvas.getContext('2d');
  const signatures = [];
  for (const [x, y, width, height] of areas) {
    if (x + width > canvas.width || y + height > canvas.height) return null;
    const {data} = context.getImageData(x, y, width, height);
    let ink = 0;
    let hash = 2166136261;
    // The corner is the local background; require actual foreground pixels
    // instead of passing on a blank (or merely allocated) frame.
    for (let i = 0; i < data.length; i += 4) {
      const pixel = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
      if (Math.abs(data[i] - data[0]) + Math.abs(data[i + 1] - data[1]) + Math.abs(data[i + 2] - data[2]) > 48) ink++;
      hash = Math.imul(hash ^ pixel, 16777619);
    }
    if (ink < 12) return null;
    signatures.push(hash);
  }
  return differentFrom && signatures.every((hash, i) => hash === differentFrom[i]) ? null : signatures;
}

export async function exerciseDocker(window, dialog, engine, renderer, ui) {
  const {webContents: contents} = window;
  const {clickButton, expectPage, mouseClick, pressKey, screenshot, waitFor} = ui;
  const requests = (method, path) => engine.requests.filter(request => request.method === method && request.path === path);
  const restart = () => requests('POST', `/containers/${engine.apiId}/restart`);
  const exec = () => requests('POST', `/containers/${engine.apiId}/exec`);
  const follow = () => requests('GET', `/containers/${engine.apiId}/logs`);
  const measurements = {};
  const measured = (name, start) => { measurements[name] = Math.round(performance.now() - start); };
  const patch = (name, description, areas, differentFrom) => expectPage(contents, description,
    inspectFrame, name, {areas, differentFrom});
  const canvasPoint = (name, sx, sy) => expectPage(contents, `${name} canvas at (${sx}, ${sy})`,
    inspectFrame, name, {at: [sx, sy]});
  const offer = async name => {
    mouseClick(contents, await expectPage(contents, `the MCP surface offer ${name}`, ({point}, name) => {
      const group = document.querySelector('.surfaces-tile [aria-label="From MCP servers"]');
      const row = [...(group?.querySelectorAll('li') ?? [])].find(item =>
        [...item.querySelectorAll('*')].some(label => label.textContent.trim() === name));
      return point(row?.querySelector('button, [role="button"]') ?? row);
    }, name));
  };
  const launcher = async () => {
    mouseClick(contents, await expectPage(contents, 'the Open… surface tab', ({point}) =>
      point(document.querySelector('.surfaces-tile button[data-tab-value="launcher"]'))));
  };
  const closeSurface = async (name, uri, released) => {
    await clickButton(contents, `Close ${name}`);
    await expectPage(contents, `the ${name} tab to close`, ({visible}, uri) =>
      ![...document.querySelectorAll('.surfaces-tile button[data-tab-value]')].some(tab =>
        visible(tab) && tab.dataset.tabValue === uri), uri);
    await waitFor(released, () => `The fake Engine connection for ${name} stayed open after closing its surface`);
  };

  const showMessageBox = dialog.showMessageBox;
  const reviews = [];
  const approve = async (operate, label, allow, sideEffects) => {
    const number = reviews.length;
    await operate();
    const review = await waitFor(() => reviews[number], () => `No Docker confirmation for ${label}`);
    assert.equal(review.parent, window);
    assert.equal(review.options.title, 'Docker');
    assert.match(`${review.options.message}\n${review.options.detail}`, label);
    assert.match(`${review.options.message}\n${review.options.detail}`, /\bapi\b/);
    const cancel = review.options.buttons.indexOf('Cancel');
    const once = review.options.buttons.indexOf('Allow once');
    assert.deepEqual([cancel, once], [0, 1]);
    assert.equal(review.options.defaultId, cancel, 'A focused Enter must default to Cancel');
    assert.equal(review.options.cancelId, cancel);
    assert.equal(sideEffects(), 0, 'The Engine action must wait for the local answer');
    const handle = window.getNativeWindowHandle();
    const xid = handle.length === 8 ? handle.readBigUInt64LE() : BigInt(handle.readUInt32LE());
    await run('/usr/bin/python3', ['-c', approveOnX11, String(xid), review.options.title,
      ...(allow ? ['Tab'] : []), 'Return'], {timeout: 5_000});
    const result = await waitFor(() => review.result, () => `The native Docker confirmation did not answer ${label}`);
    assert.equal(result.response, allow ? once : cancel);
    window.focus();
    contents.focus();
    return review.answeredAt;
  };

  try {
    await once(contents, 'did-finish-load');
    assert.equal(contents.getURL(), renderer.href);
    window.setContentSize(1280, 800);
    window.focus();
    contents.focus();
    dialog.showMessageBox = async (parent, options) => {
      const review = {parent, options};
      reviews.push(review);
      const result = await showMessageBox.call(dialog, parent, options);
      review.answeredAt = performance.now();
      review.result = result;
      return result;
    };
    await clickButton(contents, 'Add tile', {pane: 'chat'});
    await clickButton(contents, 'Surfaces', 'menu');
    await clickButton(contents, 'Maximize pane', {pane: 'surfaces'});

    // Test separate painted cells in both rows: the names, distinct states and
    // the published port. These source coordinates belong to the Docker frame,
    // not to the scaled Surfaces canvas displayed by Electron.
    const uptime = [385, 138, 190, 21];
    const cells = [[20, 112, 140, 25], [385, 112, 175, 25], [585, 112, 200, 25],
      [20, 170, 140, 25], [385, 170, 175, 25], uptime];
    const openAt = performance.now();
    await offer(inventory);
    const rows = await patch(inventory, 'the running and exited Docker rows and the published port', cells);
    assert.notEqual(rows[0], rows[3], 'Two different container names must be painted');
    assert.notEqual(rows[1], rows[4], 'The running and exited rows must paint different status');
    measured('containers_open_to_paint_ms', openAt);
    await screenshot(contents, 'containers');

    const clickRestart = async () => mouseClick(contents, await canvasPoint(inventory, 945, 138));
    await approve(clickRestart, /restart/i, false, () => restart().length);
    assert.equal(restart().length, 0, 'Cancel must leave the container untouched');
    const unchanged = await patch(inventory, 'the unchanged uptime after Cancel', [uptime]);
    assert.equal(unchanged[0], rows[5]);
    const approvedAt = await approve(clickRestart, /restart/i, true, () => restart().length);
    await waitFor(() => restart().length, () => 'The approved restart did not reach the fake Engine');
    assert.ok(restart()[0].at >= approvedAt, 'The restart request must follow the real Allow once answer');
    await patch(inventory, 'the restarted Docker container uptime', [uptime], [rows[5]]);
    measured('restart_approval_to_paint_ms', approvedAt);
    await screenshot(contents, 'restart');

    await launcher();
    await offer(logs);
    await waitFor(() => follow().length, () => 'The logs tile did not subscribe to the Engine log stream');
    assert.equal(follow()[0].query.follow, '1');
    const logArea = [[20, 62, 460, 18], [20, 568, 460, 18]];
    const backlog = await patch(logs, 'the initial Docker log tail', logArea);
    const logAt = performance.now();
    assert.equal(engine.releaseLog(), 1, 'A live Engine log stream must receive the follow-up line');
    const appended = await patch(logs, 'the appended Docker log output', logArea, backlog);
    // Only the live line reaches into these final columns of the tail.
    await patch(logs, 'the unique suffix of the live Docker log line', [[400, 568, 65, 18]]);
    measured('live_log_write_to_paint_ms', logAt);
    assert.equal(follow().length, 1, 'The new line must arrive on the existing follow request');
    await screenshot(contents, 'logs');
    contents.sendInputEvent({type: 'mouseWheel', ...await canvasPoint(logs, 360, 320), deltaX: 0, deltaY: 600});
    await patch(logs, 'earlier Docker log lines after scrolling', logArea, appended);
    await screenshot(contents, 'logs-scrolled');
    await closeSurface(logs, `surface://docker/logs/${engine.apiId}`, () => engine.activeLogs === 0);
    console.log('Docker smoke: live tail, scrollback and close verified');

    await launcher();
    await offer(shell);
    await patch(shell, 'the Docker Open Shell control before any Engine exec', [[23, 62, 145, 40]]);
    console.log('Docker smoke: shell panel opened without an Engine exec');
    assert.equal(exec().length, 0, 'Opening the shell surface must not start a shell');
    const start = async () => mouseClick(contents, await canvasPoint(shell, 92, 81));
    const shellApprovedAt = await approve(start, /shell|exec/i, true, () => exec().length);
    console.log('Docker smoke: native shell approval allowed once');
    const launch = await waitFor(() => exec()[0]?.body, () => 'The fake Engine did not receive the approved shell request');
    console.log('Docker smoke: exec creation reached the Engine fixture');
    assert.ok(exec()[0].at >= shellApprovedAt, 'The shell request must follow the real Allow once answer');
    assert.deepEqual(launch.Cmd, ['/bin/sh']);
    assert.equal(launch.AttachStdin, true);
    assert.equal(launch.Tty, true);
    await waitFor(() => engine.activeExecs === 1, () => 'The fake Engine did not upgrade the shell stream');
    console.log('Docker smoke: Engine upgraded the shell stream');
    await patch(shell, 'the connected Docker exec stream and its prompt', [[42, 63, 128, 18], [977, 23, 117, 24]]);
    console.log('Docker smoke: shell prompt painted');
    mouseClick(contents, await canvasPoint(shell, 360, 320));
    for (const letter of engine.command) pressKey(contents, letter);
    const submittedAt = performance.now();
    pressKey(contents, 'Enter');
    await waitFor(() => engine.commands.length, () => 'Typed shell input did not reach the Engine exec stream');
    assert.deepEqual(engine.commands, [engine.command]);
    console.log('Docker smoke: fixture received typed command');
    await patch(shell, 'the Docker exec reply painted below the prompt', [[20, 81, 120, 17], [20, 99, 170, 17]]);
    measured('exec_submit_to_paint_ms', submittedAt);
    await screenshot(contents, 'exec');
    await closeSurface(shell, `surface://docker/exec/${engine.apiId}`, () => engine.activeExecs === 0);

    assert.equal(restart().length, 1, 'Only the allowed restart may reach the Engine');
    assert.equal(exec().length, 1, 'Only the allowed shell may reach the Engine');
    assert.equal(reviews.length, 3, 'Every requested Docker action needs its own confirmation');
    assert.deepEqual(engine.unexpected, []);
    console.log(`Docker smoke measurements (isolated fake Engine; rounded milliseconds): ${JSON.stringify(measurements)}`);
    if (process.env.OMGUI_SMOKE_EVIDENCE_DIR) {
      await writeFile(join(process.env.OMGUI_SMOKE_EVIDENCE_DIR, 'docker-measurements.json'),
        `${JSON.stringify(measurements, null, 2)}\n`);
    }
  } catch (error) {
    console.error('Fake Docker Engine requests:', engine.requests, 'Unexpected:', engine.unexpected);
    throw error;
  } finally {
    dialog.showMessageBox = showMessageBox;
  }
}
