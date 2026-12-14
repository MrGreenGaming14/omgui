import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';

export const localImageTurn = {prompt: 'Show the orchard diagrams', heading: 'Orchard diagrams'};
// Tiny solid-color fixtures. JPEG is lossy; its replay allows rounding by a few channels.
export const localImages = [
  {file: 'orbit.png', alt: 'Ringed planet', format: 'PNG', width: 1, height: 1, rgba: [255, 0, 0, 255],
    base64: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg=='},
  {file: 'garden.JPEG', alt: 'Garden plan', format: 'JPEG', width: 3, height: 2, rgba: [240, 20, 50, 255],
    base64: '/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAACAAMDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAb/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFQEBAQAAAAAAAAAAAAAAAAAABQf/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIRAxEAPwCYAFrA/9k='},
  {file: 'blue sky.webp', alt: 'Blue sky', format: 'WebP', width: 2, height: 3, rgba: [20, 80, 240, 255], absolute: true,
    base64: 'UklGRh4AAABXRUJQVlA4TBEAAAAvAYAAAAdQqFIUvv+BiOh/AAA='},
];
const missing = {file: 'moon.webp', alt: 'Missing moon diagram'};
// A non-square landscape exercises letterboxing and makes inline captures readable.
const landscape = 'iVBORw0KGgoAAAANSUhEUgAAAIAAAABQBAMAAAAjLmDXAAAAElBMVEX/////9a2Az+OVx2YrjnYqY4DsV1jWAAABo0lEQVR42u3UQW6DMBCF4SekHICegEbyCcwJIncfIeb+VynghGB7zIztBZuM1C4sz5efNA3ujYMv8AUuAfr+pwno+0hA+X4olAG/HuivA177x2fggaEVQHf6BMdnYIEBaAMAPkELLAF8ghZY99kEJbAF4Fb/V4CfamB4AV3tJxHIJ2gAH0BPPkHx37gs0/qzEFXfB8OySritv6mr+UbaNp8eoIrvROMBv09TOUDhFAMmAqZSgKg4AWcBmgScBhQCaYDiGXAawCSYPEDs3JNPWg4wPDCln7QMQKRIMMkRhIAoIUUhBQS3TXoGKSBIYFSIAYfL3CHEgE+C4U4hB+yvxrqQA96AYcvwkAP8TcOfw7mHFOATMvICOPdHcgL/Is5tgHNyAnc6ux2QiCmzfgDkiqQ+BoqIfScA5HczqGcAHTEfF2JAQYTXU0Ag4ssccELMTgdk/iAzczEHcAR7LQ/ExHoylgFHYqm364xlwPvdnP02RwiAJ2w0RYCz3KgBmx0NYM9HAKxixixgtTNygC0aNG3HgK0YNG1/AFs9aNpeAds41wP/x2IEImazlMsAAAAASUVORK5CYII=';
const svg = {file: 'active.svg', alt: 'Unsupported vector'};
// Separate single-preview paragraphs that still form one two-card gallery.
const ridges = [{file: 'north-ridge.png', alt: 'North ridge chart'}, {file: 'south-ridge.png', alt: 'South ridge chart'}];
const ridgeLabels = ridges.map(({file, alt}) => `Open ${file} — ${alt}`);

export function localImageReply(folder) {
  const links = localImages.map(({file, alt, absolute}) => {
    const destination = (absolute ? join(folder, file) : file).split('/').map(encodeURIComponent).join('/');
    return {image: `![${alt}](${destination})`, link: `[Inspect ${alt} via link](${destination})`};
  });
  // Prose keeps each preview block its own gallery or single card.
  return [localImageTurn.heading, links.map(ref => ref.image).join('.\n'),
    'The same diagrams as links:', links.map(ref => ref.link).join('.\n'),
    'A diagram that is not on disk yet:', `![${missing.alt}](${missing.file})`,
    'A vector the inline preview does not decode:', `![${svg.alt}](${svg.file})`,
    'The two ridge charts:', ...ridges.map(({file, alt}) => `![${alt}](${file})`),
    'Both charts use the same survey readings.'].join('\n\n');
}

export async function seedLocalImages(folder) {
  await Promise.all([
    ...localImages.map(({file, base64}) => writeFile(join(folder, file), Buffer.from(base64, 'base64'))),
    ...ridges.map(({file}) => writeFile(join(folder, file), Buffer.from(landscape, 'base64'))),
    writeFile(join(folder, svg.file), '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>'),
  ]);
  return [Buffer.from(localImages[0].base64, 'base64'), Buffer.from(landscape, 'base64')];
}

// Reads the ridge gallery once it matches `want`: an optional layout ('row' or 'stacked') and Chat zoom bounds.
function ridgeGallery(contents, expectPage, want) {
  return expectPage(contents, `ridge previews ${JSON.stringify(want)}`, ({button, transcript, paneRect}, labels, want) => {
    const cards = labels.map(label => button(label, transcript));
    const gallery = cards[0]?.closest('.surface-preview-gallery');
    if (!gallery || gallery.children.length !== cards.length ||
      cards.some((card, index) => !gallery.children[index].contains(card))) return null;
    gallery.scrollIntoView({block: 'start', behavior: 'instant'});
    if (cards.some(card => !card.querySelector('.surface-preview-canvas')?.width)) return null;
    const style = getComputedStyle(gallery);
    const scale = parseFloat(style.getPropertyValue('--omgui-chat-preview-scale')) || 1;
    if ((want.scale !== undefined && scale !== want.scale) || (want.above !== undefined && !(scale > want.above)) ||
      (want.below !== undefined && !(scale < want.below))) return null;
    const [first, second] = cards.map(card => card.getBoundingClientRect());
    const layout = Math.abs(first.top - second.top) < 1 && second.left >= first.right ? 'row'
      : Math.abs(first.left - second.left) < 1 && second.top >= first.bottom ? 'stacked' : null;
    if (!layout || (want.layout && layout !== want.layout)) return null;
    const captions = cards.map(card => {
      const name = card.querySelector('.surface-preview-name');
      const meta = card.querySelector('.surface-preview-meta');
      return name.scrollWidth <= name.clientWidth && meta?.getClientRects().length ? name.textContent : null;
    });
    const frames = cards.map(card => card.querySelector('.surface-preview-frame').getBoundingClientRect().height);
    return {layout, scale, captions, frames, width: gallery.getBoundingClientRect().width,
      gap: parseFloat(style.columnGap), track: 16 * parseFloat(getComputedStyle(document.documentElement).fontSize) * scale,
      cards: [first.width, second.width], heights: [first.height, second.height],
      chat: paneRect('chat')?.width ?? null, viewport: innerWidth};
  }, ridgeLabels, want);
}

function assertRidgeLayout(state) {
  const {layout, captions, cards: [first, second], width, gap, track} = state;
  assert.deepEqual(captions, ridges.map(({file}) => file), 'gallery captions keep the full name and size');
  if (layout === 'row') {
    assert.ok(Math.abs(first - second) < 1 && first >= track - 0.5 && first + second + gap <= width + 0.5,
      `two ~16rem cards share the row: ${JSON.stringify(state)}`);
  } else {
    assert.ok(Math.abs(first - width) < 1 && Math.abs(second - width) < 1, `stacked cards span the gallery: ${JSON.stringify(state)}`);
    assert.ok(2 * track + gap > width - 0.5, `cards stack only when two do not fit: ${JSON.stringify(state)}`);
  }
}

async function screenshotGallery(contents, screenshot, label) {
  // capturePage can otherwise return the last frame before the zoom or scroll.
  await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
  await screenshot(contents, label);
}

// Adjacent previews sit side by side while two fit at the Chat zoom; zooming in at the same width stacks them.
async function exerciseGalleryWrap(contents, {expectPage, mouseClick, pressKey, screenshot}) {
  const orchardItems = await expectPage(contents, 'an odd first gallery card keeps its column', ({transcript}) => {
    const items = [...(transcript?.querySelector('.surface-preview-gallery')?.children ?? [])].map(item => item.getBoundingClientRect());
    return items.length === 3 && items.every(item => item.width) &&
      items.map(({left, top, width}) => ({left, top, width}));
  });
  assert.ok(orchardItems.every(({width}) => Math.abs(width - orchardItems[0].width) < 1) &&
    Math.abs(orchardItems[1].top - orchardItems[0].top) < 1 && Math.abs(orchardItems[2].left - orchardItems[0].left) < 1,
    `three previews fill two equal columns in order: ${JSON.stringify(orchardItems)}`);
  const row = await ridgeGallery(contents, expectPage, {layout: 'row', scale: 1});
  assertRidgeLayout(row);
  await screenshotGallery(contents, screenshot, 'gallery-row');
  mouseClick(contents, await expectPage(contents, 'a clickable composer', ({point, composer}) => point(composer)));
  let state = row;
  let steps = 0;
  while (state.layout === 'row') {
    assert.ok(state.scale < 2, 'the ridge previews must stack before the largest Chat zoom');
    pressKey(contents, '=', ['control', 'shift']);
    steps += 1;
    state = await ridgeGallery(contents, expectPage, {above: state.scale});
    assertRidgeLayout(state);
    assert.deepEqual([state.width, state.chat, state.viewport], [row.width, row.chat, row.viewport], 'Chat zoom keeps the width');
  }
  assert.ok(state.frames.every(height => height > row.frames[0]), 'stacked previews grow with the Chat zoom');
  await screenshotGallery(contents, screenshot, 'gallery-zoom-stacked');
  for (; steps > 0; steps -= 1) {
    pressKey(contents, '-', ['control']);
    state = await ridgeGallery(contents, expectPage, {below: state.scale});
  }
  assert.deepEqual(state, row, 'zooming back out restores the row');
}

async function exerciseNarrowGallery(contents, expectPage, screenshot) {
  const narrow = await ridgeGallery(contents, expectPage, {layout: 'stacked', scale: 1});
  assertRidgeLayout(narrow);
  await screenshotGallery(contents, screenshot, 'gallery-narrow');
}

async function exerciseComposerAttachments(contents, folder, {clickButton, expectPage, screenshot}) {
  const images = [...localImages,
    {file: 'sample.bmp', width: 3, height: 2,
      base64: 'Qk1OAAAAAAAAADYAAAAoAAAAAwAAAAIAAAABABgAAAAAABgAAADEDgAAxA4AAAAAAAAAAAAATqkVTqkVTqkVAAAATqkVTqkVTqkVAAAA'},
    {file: 'sample.gif', width: 3, height: 2,
      base64: 'R0lGODdhAwACAIEAABWpTgAAAAAAAAAAACwAAAAAAwACAAAIBgABCBwYEAA7'},
    {file: 'sample.svg', width: 3, height: 2,
      text: '<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2"><rect width="3" height="2" fill="#15a94e"/></svg>'},
    {file: 'scalable.svg', width: 144, height: 72,
      text: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1"><rect width="2" height="1" fill="#15a94e"/></svg>'},
  ];
  const references = ['sample.docx', 'corrupt.jpg'];
  await Promise.all([
    ...images.map(({file, base64, text}) => writeFile(join(folder, file), text ?? Buffer.from(base64, 'base64'))),
    ...references.map(file => writeFile(join(folder, file), 'Not an image')),
  ]);
  const files = [...images.map(({file}) => file), ...references];
  await clickButton(contents, 'Attach files');
  const selector = 'dialog[open][aria-label="Attach files"] input[type=file]';
  await expectPage(contents, 'the composer file picker', (_page, selector) => !!document.querySelector(selector), selector);
  const cdp = contents.debugger;
  cdp.attach('1.3');
  try {
    const {root} = await cdp.sendCommand('DOM.getDocument');
    const {nodeId} = await cdp.sendCommand('DOM.querySelector', {nodeId: root.nodeId, selector});
    await cdp.sendCommand('DOM.setFileInputFiles', {nodeId, files: files.map(file => join(folder, file))});
  } finally {
    cdp.detach();
  }
  await clickButton(contents, 'Attach files', 'attachmentDialog');
  await expectPage(contents, 'PNG and original non-PNG attachments have decoded previews', ({visible, composer}, images) => {
    const draft = composer?.closest('.conversation-composer');
    return images.every(({file, width, height}) => {
      const preview = [...(draft?.querySelectorAll('canvas[role="img"]') ?? [])].find(canvas =>
        canvas.getAttribute('aria-label') === (file.endsWith('.png') ? 'Pasted image 1' : `Preview of ${file}`));
      return visible(preview) && preview.width === width && preview.height === height &&
        preview.getContext('2d').getImageData(0, 0, 1, 1).data[3] === 255;
    });
  }, images.map(({file, width, height}) => ({file, width, height})));
  await expectPage(contents, 'Office and corrupt images remain removable file references', ({button, visible}, references) =>
    references.every(file => button(`Remove ${file}`)) &&
    ![...document.querySelectorAll('.composer-files canvas')].some(canvas =>
      references.some(file => canvas.getAttribute('aria-label') === `Preview of ${file}`) && visible(canvas)), references);
  await screenshot(contents, 'composer-attachment-previews');
  for (const file of files) await clickButton(contents, file.endsWith('.png') ? 'Remove image 1' : `Remove ${file}`);
  await expectPage(contents, 'removing files also clears their previews', ({composer}) =>
    !composer?.closest('.conversation-composer')?.querySelector('.composer-image-preview, .composer-files'));
}

async function exerciseSidebarZoom(contents, {expectPage, clickButton, clickTab, detachSidebar, focusButtonByKeyboard, mouseClick, pressKey, screenshot}) {
  const size = (target, other, direction) => expectPage(target, 'the sidebar content scale', ({button, nav}, other, direction) => {
    const height = button('New session', nav)?.getBoundingClientRect().height;
    return height && (other === null || direction * (height - other) > 0) ? height : null;
  }, other ?? null, direction ?? 0);
  const geometry = () => expectPage(contents, 'the window and chat layout', ({composer, paneRect}) => composer && [
    paneRect('sidebar').width, paneRect('chat').width, composer.getBoundingClientRect().height, innerWidth, devicePixelRatio,
  ]);
  const baseline = await geometry();
  const original = await size(contents);
  await clickTab(contents, 'sidebar');
  pressKey(contents, '=', ['control', 'shift']);
  const larger = await size(contents, original, 1);
  assert.deepEqual(await geometry(), baseline);
  await screenshot(contents, 'sidebar-zoom-only');
  mouseClick(contents, await expectPage(contents, 'a non-interactive sidebar label', ({nav, point}) =>
    point([...nav.querySelectorAll('p, span')].find(element => element.textContent === 'This computer'))));
  pressKey(contents, '-', ['control']);
  assert.equal(await size(contents, larger, -1), original);

  const detached = await detachSidebar();
  const detachedOriginal = await size(detached);
  await focusButtonByKeyboard(detached, 'Return to workspace');
  pressKey(detached, '=', ['control']);
  const detachedLarger = await size(detached, detachedOriginal, 1);
  pressKey(detached, '-', ['control']);
  assert.equal(await size(detached, detachedLarger, -1), detachedOriginal);
  await clickButton(detached, 'Return to workspace');
  assert.equal(await size(contents), original);
  assert.deepEqual(await geometry(), baseline);
}

export async function exerciseLocalImages(contents, folder, setTheme, ui) {
  const {clickButton, clickTab, chooseByKeyboard, expectPage, mouseClick, pressKey, screenshot, resize} = ui;
  await exerciseSidebarZoom(contents, ui);
  await exerciseComposerAttachments(contents, folder, ui);
  await exerciseGalleryWrap(contents, ui);
  async function inspect(image, label, alt, open, capture) {
    const {width, height, format, rgba} = image;
    await open();
    const rendered = await expectPage(contents, `decoded ${format} from ${label}`, ({visible, name}, width, height) => {
      const canvas = document.querySelector('dialog[open] canvas[role="img"]');
      if (!canvas?.width) return null;
      const inspector = canvas.closest('dialog[open]');
      const status = [...(inspector?.querySelectorAll('[role="status"]') ?? [])]
        .filter(visible).map(node => node.textContent.trim()).find(Boolean);
      if (!status || status === 'Loading image…') return null;
      const pixels = canvas.width === width && canvas.height === height
        ? [...canvas.getContext('2d').getImageData(0, 0, width, height).data] : [];
      return {visible: visible(canvas), dialog: inspector && name(inspector), name: name(canvas), width: canvas.width,
        height: canvas.height, status, pixels};
    }, width, height);
    const {pixels, ...preview} = rendered;
    assert.deepEqual(preview, {visible: true, dialog: alt, name: alt, width, height, status: `${width} × ${height} · ${format}`});
    assert.ok(pixels.every((value, index) => Math.abs(value - rgba[index % 4]) <= (format === 'JPEG' ? 3 : 0)),
      `${label}: expected pixel ${rgba}; received ${pixels.slice(0, 4)}`);
    if (capture) {
      await expectPage(contents, 'settled image inspector', () => {
        const dialog = document.querySelector('dialog[open]');
        return dialog && dialog.getAnimations({subtree: true}).every(animation => animation.playState !== 'running');
      });
      await screenshot(contents, capture);
    }
    pressKey(contents, 'Escape');
    await expectPage(contents, `Escape returns focus to ${label}`, ({button, transcript}, label) =>
      !document.querySelector('dialog[open]') && document.activeElement === button(label, transcript), label);
  }

  async function show(image, label, keyboard = false) {
    const {width, height, rgba, format, file} = image;
    const pixels = await expectPage(contents, `inline ${label}`, ({button, transcript}, label, width, height) => {
      const card = button(label, transcript);
      card?.scrollIntoView({block: 'center', behavior: 'instant'});
      const canvas = card?.querySelector('.surface-preview-canvas');
      if (canvas?.width !== width || canvas.height !== height || !canvas.clientWidth) return null;
      return [...canvas.getContext('2d').getImageData(0, 0, width, height).data];
    }, label, width, height);
    assert.ok(pixels.every((value, i) => Math.abs(value - rgba[i % 4]) <= (format === 'JPEG' ? 3 : 0)));
    await (keyboard ? chooseByKeyboard : clickButton)(contents, label, 'transcript');
    await expectPage(contents, `Surfaces displays ${file}`, ({visible, name}, file) => {
      const page = [...document.querySelectorAll('.surfaces-tile .surfaces-page')].find(visible);
      return page?.width && name(page) === `${file}, page 1`;
    }, file);
  }

  for (const theme of ['light', 'dark']) {
    setTheme(theme);
    await expectPage(contents, `${theme} theme`, (_page, variant) => document.documentElement.dataset.theme === variant, theme);
    if (theme === 'dark') pressKey(contents, 'End');
    await expectPage(contents, 'sent attachments in view', ({button, transcript}) => {
      const sent = button('Open image 1', transcript);
      sent?.scrollIntoView({block: 'center', behavior: 'instant'});
      return !!sent;
    });
    const pixels = await expectPage(contents, 'both sent PNGs before opening the inspector', ({button, transcript, visible}) => {
      const canvases = ['Open image 1', 'Open image 2'].map(label => button(label, transcript)?.querySelector('canvas'));
      if (canvases.some(canvas => !canvas?.width || !visible(canvas) || !canvas.clientWidth || !canvas.clientHeight)) return null;
      const composerTop = document.querySelector('.composer-area').getBoundingClientRect().top;
      if (canvases.some(canvas => canvas.getBoundingClientRect().bottom > composerTop)) return null;
      return canvases.map(canvas => [...canvas.getContext('2d').getImageData(0, 0, 1, 1).data]);
    });
    assert.deepEqual(pixels, [localImages[0].rgba, [128, 207, 227, 255]]);
    // Canvas reads are synchronous, but capturePage samples the last composited frame.
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    await screenshot(contents, `sent-image-${theme}`);
    for (const {file, alt} of [missing, svg]) {
      const reason = file === missing.file ? 'File not found' : 'Only still PNG, JPEG, and WebP';
      await expectPage(contents, `named fallback without Open for ${file}`, ({button, transcript}, file, alt, reason) =>
        [...transcript.querySelectorAll('[role="status"]')].some(node =>
          node.textContent.includes(`Image unavailable: ${file} — ${alt}. ${reason}`)) &&
        !button(`Open ${file} — ${alt}`, transcript), file, alt, reason);
    }
    await expectPage(contents, 'adjacent previews form a gallery', ({transcript}) =>
      transcript.querySelector('.surface-preview-gallery')?.children.length === 3);
    for (const image of localImages) await show(image, `Open ${image.file} — ${image.alt}`);
    for (const image of localImages) await show(image, `Open ${image.file} — Inspect ${image.alt} via link`, true);
    const tabs = await expectPage(contents, 'Surfaces tabs beside chat', ({visible, transcript, name}) =>
      visible(transcript) && [...document.querySelectorAll('.surfaces-tile [data-tab-value]')].filter(visible).map(name));
    for (const {file} of localImages) {
      assert.equal(tabs.filter(tab => tab === file).length, 1, `one ${file} tab among ${JSON.stringify(tabs)}`);
    }
    await screenshot(contents, `local-images-${theme}`);
    await inspect(localImages[0], 'Open image 1', 'Image 1', () => chooseByKeyboard(contents, 'Open image 1', 'transcript'));
  }

  const webp = localImages.find(image => image.format === 'WebP');
  await writeFile(join(folder, missing.file), Buffer.from(webp.base64, 'base64'));
  const recovered = `Open ${missing.file} — ${missing.alt}`;
  await chooseByKeyboard(contents, `Retry ${missing.file}`, 'transcript');
  await expectPage(contents, 'Retry recovers the new local file and leaves focus on Open', ({button, transcript}, label) =>
    document.activeElement === button(label, transcript), recovered);
  await show({...webp, file: missing.file}, recovered, true);
  // The recovered single card scales with Chat zoom; gallery cards may keep their column width.
  const chatGeometry = (before, direction) => expectPage(contents, 'chat and document zoom are independent', ({button, transcript, composer}, before, direction, label) => {
    const thumb = button(label, transcript)?.querySelector('.surface-preview-frame');
    const paragraph = transcript?.querySelector('p[data-transcript-message], [data-transcript-message] p, .astryx-markdown p');
    const page = document.querySelector('.surfaces-tile .surfaces-page');
    if (!thumb || !paragraph || !composer || !page?.width) return null;
    const next = {
      text: parseFloat(getComputedStyle(paragraph).fontSize),
      composer: parseFloat(getComputedStyle(composer).fontSize),
      thumb: thumb.getBoundingClientRect().height,
      attachment: transcript.querySelector('.sent-image-preview').getBoundingClientRect().height,
      page: page.getBoundingClientRect().width,
      panes: [...document.querySelectorAll('[data-pane]')].map(pane => pane.clientWidth),
      viewport: [innerWidth, devicePixelRatio],
    };
    if (before && !(direction * (next.text - before.text) > 0 && direction * (next.thumb - before.thumb) > 0)) return null;
    return next;
  }, before ?? null, direction ?? 0, recovered);
  const baseline = await chatGeometry();
  mouseClick(contents, await expectPage(contents, 'a clickable composer', ({point, composer}) => point(composer)));
  pressKey(contents, '=', ['control', 'shift']);
  const larger = await chatGeometry(baseline, 1);
  assert.ok(larger.composer > baseline.composer);
  assert.ok(larger.attachment > baseline.attachment);
  assert.deepEqual([larger.page, larger.panes, larger.viewport], [baseline.page, baseline.panes, baseline.viewport]);
  await screenshot(contents, 'chat-zoom-only');
  pressKey(contents, '-', ['control']);
  assert.deepEqual(await chatGeometry(larger, -1), baseline);

  const docWidth = (other, direction) => expectPage(contents, 'the Surfaces page zooms', (_page, other, direction) => {
    const page = document.querySelector('.surfaces-tile .surfaces-page');
    const width = page?.getBoundingClientRect().width;
    return width && (other === null || direction * (width - other) > 0) ? width : null;
  }, other ?? null, direction ?? 0);
  const pageStart = await docWidth();
  await clickButton(contents, 'Zoom in');
  const buttonZoom = await docWidth(pageStart, 1);
  mouseClick(contents, await expectPage(contents, 'a clickable document viewport', ({point}) =>
    point(document.querySelector('.surfaces-pages'))));
  pressKey(contents, '-', ['control']);
  assert.equal(await docWidth(buttonZoom, -1), pageStart);
  pressKey(contents, '=', ['control']);
  assert.equal(await docWidth(pageStart, 1), buttonZoom);
  assert.deepEqual(await chatGeometry(), {...baseline, page: buttonZoom});
  await clickTab(contents, 'surfaces');
  await screenshot(contents, 'surfaces-zoom-only');
  pressKey(contents, '-', ['control']);
  assert.equal(await docWidth(buttonZoom, -1), pageStart);
  resize(390, 844);
  await expectPage(contents, 'compact chat', () => !!document.querySelector('.tile-workbench[data-compact="true"]'));
  const first = localImages[0];
  await show(first, `Open ${first.file} — ${first.alt}`);
  const compactStart = await docWidth();
  await clickButton(contents, 'Zoom in');
  const compactLarger = await docWidth(compactStart, 1);
  pressKey(contents, '-', ['control']);
  assert.equal(await docWidth(compactLarger, -1), compactStart);
  await screenshot(contents, 'surface-phone');
  await clickButton(contents, 'Back to chat');
  await expectPage(contents, 'compact chat restored', ({visible, transcript}) => {
    if (!visible(transcript) || document.querySelector('dialog[open][aria-label="Surfaces"]')) return false;
    const {left, right, top, bottom} = transcript.getBoundingClientRect();
    const y = (Math.max(top, 0) + Math.min(bottom, innerHeight)) / 2;
    return transcript.contains(document.elementFromPoint((left + right) / 2, y));
  });
  await screenshot(contents, 'surface-phone-chat');
  await exerciseNarrowGallery(contents, expectPage, screenshot);

  // A locked desktop layout also uses the fullscreen overlay when it has no Surfaces tile.
  resize(1280, 800);
  await clickButton(contents, 'Close Surfaces', {pane: 'surfaces'});
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Lock layout', 'menu');
  await show(first, `Open ${first.file} — ${first.alt}`);
  const launcherHeight = (previous = null, direction = 0) =>
    expectPage(contents, 'the desktop Surfaces overlay launcher zooms', ({visible}, previous, direction) => {
      const overlay = document.querySelector('dialog[open][aria-label="Surfaces"]');
      const strip = overlay?.querySelector('.surfaces-strip');
      const height = strip?.getBoundingClientRect().height;
      if (!visible(strip) || innerWidth < 1200 || overlay.querySelector('.surfaces-pages')) return null;
      return previous === null || direction * (height - previous) > 0 ? height : null;
    }, previous, direction);
  await clickButton(contents, 'Open…');
  const launcherStart = await launcherHeight();
  pressKey(contents, '=', ['control']);
  const launcherLarger = await launcherHeight(launcherStart, 1);
  pressKey(contents, '-', ['control']);
  assert.equal(await launcherHeight(launcherLarger, -1), launcherStart);
  await clickButton(contents, 'Back to chat');
  assertRidgeLayout(await ridgeGallery(contents, expectPage, {layout: 'row', scale: 1}));
}
