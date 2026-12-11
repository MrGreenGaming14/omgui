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
const svg = {file: 'active.svg', alt: 'Unsupported vector'};

export function localImageReply(folder) {
  return [localImageTurn.heading, ...localImages.flatMap(({file, alt, absolute}) => {
    const destination = (absolute ? join(folder, file) : file).split('/').map(encodeURIComponent).join('/');
    return [`![${alt}](${destination})`, `[Inspect ${alt} via link](${destination})`];
  }), `![${missing.alt}](${missing.file})`, `![${svg.alt}](${svg.file})`].join('\n\n');
}

export async function seedLocalImages(folder) {
  await Promise.all([
    ...localImages.map(({file, base64}) => writeFile(join(folder, file), Buffer.from(base64, 'base64'))),
    writeFile(join(folder, svg.file), '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>'),
  ]);
  return Buffer.from(localImages[0].base64, 'base64');
}

export async function exerciseLocalImages(contents, folder, setTheme, {
  clickButton, chooseByKeyboard, expectPage, pressKey, screenshot,
}) {
  async function inspect(image, label, alt, open, capture) {
    const {width, height, format, rgba} = image;
    await open();
    const rendered = await expectPage(contents, `decoded ${format} from ${label}`, ({visible, name}, width, height) => {
      const canvas = document.querySelector('canvas[role="img"]');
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

  for (const theme of ['light', 'dark']) {
    setTheme(theme);
    await expectPage(contents, `${theme} theme`, (_page, variant) => document.documentElement.dataset.theme === variant, theme);
    for (const {file, alt} of [missing, svg]) {
      const reason = file === missing.file ? 'File not found' : 'Only still PNG, JPEG, and WebP';
      await expectPage(contents, `named fallback without Open for ${file}`, ({button, transcript}, file, alt, reason) =>
        [...transcript.querySelectorAll('[role="status"]')].some(node =>
          node.textContent.includes(`Image unavailable: ${file} — ${alt}. ${reason}`)) &&
        !button(`Open ${file} — ${alt}`, transcript), file, alt, reason);
    }
    for (const image of localImages) {
      const {file, alt, format} = image;
      const reference = `Open ${file} — ${alt}`;
      const linkAlt = `Inspect ${alt} via link`;
      const link = `Open ${file} — ${linkAlt}`;
      await inspect(image, reference, alt, () => clickButton(contents, reference, 'transcript'),
        format === 'WebP' ? `local-images-${theme}` : undefined);
      await inspect(image, reference, alt, () => pressKey(contents, 'Enter'));
      await inspect(image, link, linkAlt, async () => {
        // The preceding Escape restored focus to the reference. Its ordinary
        // Markdown link is the very next tab stop, even as other UI mounts.
        pressKey(contents, 'Tab');
        await expectPage(contents, `Tab focuses ${link}`, ({button, transcript}, label) =>
          document.activeElement === button(label, transcript), link);
        pressKey(contents, 'Enter');
      });
      await inspect(image, link, linkAlt, () => clickButton(contents, link, 'transcript'));
    }
    await inspect(localImages[0], 'Open image 1', 'Image 1', () => chooseByKeyboard(contents, 'Open image 1', 'transcript'));
  }

  const webp = localImages.find(image => image.format === 'WebP');
  await writeFile(join(folder, missing.file), Buffer.from(webp.base64, 'base64'));
  const recovered = `Open ${missing.file} — ${missing.alt}`;
  await chooseByKeyboard(contents, `Retry ${missing.file}`, 'transcript');
  await expectPage(contents, 'Retry recovers the new local file and leaves focus on Open', ({button, transcript}, label) =>
    document.activeElement === button(label, transcript), recovered);
  await inspect(webp, recovered, missing.alt, () => pressKey(contents, 'Enter'));
}
