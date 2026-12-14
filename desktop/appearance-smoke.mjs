import assert from 'node:assert/strict';

const draft = 'A draft to keep while changing how I read and write';

// Measure painted text, not the settings payload. Use the existing reply and
// editor even while the modal is open; neither should need a remount to scale.
function chatPaint({visible}, reply, scale, narrowerThan) {
  const transcript = document.querySelector('[role="log"][aria-label="Transcript"]');
  const paragraph = [...(transcript?.querySelectorAll('.astryx-markdown [role="paragraph"].astryx-markdown-paragraph') ?? [])]
    .find(node => node.textContent === reply);
  const composer = document.querySelector('textarea[aria-label="Message"]');
  if (!visible(paragraph) || !visible(composer)) return null;
  const inputSize = parseFloat(getComputedStyle(composer).fontSize);
  if (scale && inputSize !== scale * parseFloat(getComputedStyle(composer.closest('.workspace')).fontSize)) return null;
  const column = transcript.getBoundingClientRect().width;
  if (narrowerThan != null && column >= narrowerThan) return null;
  const range = document.createRange();
  range.selectNodeContents(paragraph);
  return {
    replySize: parseFloat(getComputedStyle(paragraph).fontSize),
    inputSize,
    lines: new Set([...range.getClientRects()].map(rect => rect.top)).size,
    column,
    inputWidth: composer.getBoundingClientRect().width,
    draft: composer.value,
  };
}

export async function exerciseAppearance(contents, chat, relaunch, ui) {
  const {clickButton, evaluate, expectPage, mouseClick, pressKey, screenshot, typeMessage} = ui;
  const openAppearance = async (size = '200') => {
    await clickButton(contents, 'Settings', 'nav');
    await clickButton(contents, 'Appearance', 'settings');
    await expectField('Text size', size);
  };
  const expectField = (label, value) => expectPage(contents, `${label} is ${JSON.stringify(value)}`,
    ({ready, settingsField}, label, value) => {
      const field = settingsField(label);
      return ready(field) && field.value === value;
    }, label, value);
  const focusField = async label => {
    const tabStops = await expectPage(contents, `the ${label} field`, ({ready, settings, settingsField}, label) =>
      ready(settingsField(label)) && settings.querySelectorAll('input, select, button, a[href], [tabindex]').length, label);
    for (let index = 0; index <= tabStops; index++) {
      if (await evaluate(contents, ({settingsField}, label) => document.activeElement === settingsField(label), label)) return;
      pressKey(contents, 'Tab');
      await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(resolve))');
    }
    assert.fail(`Could not reach the ${label} field with Tab`);
  };
  const selectTheme = async theme => {
    mouseClick(contents, await expectPage(contents, 'theme selector', ({point, settingsField}) => point(settingsField('Theme'))));
    mouseClick(contents, await expectPage(contents, `the ${theme} option`, ({point}, theme) =>
      point([...document.querySelectorAll('[role="option"]')].find(option => option.textContent.trim() === theme)), theme));
    await expectTheme(theme);
  };
  const expectTheme = theme => expectPage(contents, `current Theme is ${theme}`,
    ({settingsField}, theme) => settingsField('Theme')?.innerText.trim() === theme, theme);
  const closed = () => expectPage(contents, 'Settings closed in the original conversation',
    ({settings, headingIs, hasMessage}, title, reply) => !settings && headingIs(title) && hasMessage(reply), chat.prompt, chat.reply);
  const paint = (scale, narrowerThan) => expectPage(contents, narrowerThan == null
    ? 'measurable reply and message editor at the expected scale'
    : `the reading column to narrow below ${narrowerThan}px`, chatPaint, chat.reply, scale, narrowerThan);
  const expectDraft = async () => assert.equal((await paint()).draft, draft, 'The unsent draft must stay in the same conversation');
  const editLength = async value => {
    await focusField('Chat line length');
    pressKey(contents, 'A', ['control']);
    await expectPage(contents, 'the entire line length selected', ({settingsField}) => {
      const field = settingsField('Chat line length');
      return field.selectionStart === 0 && field.selectionEnd === field.value.length;
    });
    await contents.insertText(value);
    await expectField('Chat line length', value);
  };
  const unapplied = () => expectPage(contents, 'an unapplied notice associated with Chat line length', ({settingsField}) => {
    const field = settingsField('Chat line length');
    return (field?.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean)
      .some(id => /unapplied/i.test(document.getElementById(id)?.textContent));
  });
  const prompt = (canApply, keyboard = false) => expectPage(contents,
    `the unapplied line length prompt with three choices${keyboard ? ' and keyboard focus' : ''}`,
    ({button, ready, visible}, canApply, keyboard) => {
      const dialog = document.querySelector('dialog:modal[aria-label="Apply chat line length?"]');
      if (!visible(dialog) || !/line length/i.test(dialog.innerText)) return false;
      const apply = button('Apply', dialog);
      return visible(apply) && ready(apply) === canApply &&
        ready(button('Discard', dialog)) && ready(button('Continue editing', dialog)) &&
        (!keyboard || (document.hasFocus() && dialog.contains(document.activeElement)));
    }, canApply, keyboard);
  const noPrompt = () => expectPage(contents, 'only the original Settings dialog is open', ({settings}) =>
    settings && document.querySelectorAll('dialog[open]').length === 1);
  const close = () => clickButton(contents, 'Close', 'settings');

  if (relaunch) {
    await openAppearance();
    await expectField('Chat line length', '32');
    await expectField('Reduce motion', 'true');
    await expectTheme('Dark');
    const enlarged = await paint(2);
    await screenshot(contents, 'appearance-relaunch');
    await clickButton(contents, 'Reset text size', 'settings');
    await expectField('Text size', '100');
    await expectField('Chat line length', '32');
    await expectField('Reduce motion', 'true');
    await expectTheme('Dark');
    await close();
    await closed();
    const reset = await paint(1);
    assert.equal(reset.replySize * 2, enlarged.replySize, 'Reset must restore normal reply glyphs');
    assert.equal(reset.inputSize * 2, enlarged.inputSize, 'Reset must restore normal composer glyphs');
    assert.equal(reset.column, enlarged.column, 'Reset must leave the persisted reading width alone');
    assert.equal(reset.inputWidth, enlarged.inputWidth, 'Reset must leave the composer width alone');
    await screenshot(contents, 'appearance-reset');

    await openAppearance('100');
    await editLength('480');
    await clickButton(contents, 'Apply line length', 'settings');
    await expectPage(contents, '480 characters applied', ({settings}) => settings.innerText.includes('Chat line length applied: 480'));
    await close();
    await closed();
    await expectPage(contents, 'the wider transcript and composer share both edges without overflow',
      ({composer, transcript}, previousWidth) => {
        const chat = transcript.getBoundingClientRect();
        const input = composer.closest('.composer-area').getBoundingClientRect();
        return chat.width > previousWidth && Math.abs(chat.left - input.left) < 1 && Math.abs(chat.right - input.right) < 1 &&
          document.documentElement.scrollWidth <= innerWidth;
      }, reset.column);
    return;
  }

  await typeMessage(contents, draft);
  await openAppearance('100');
  // Compare scale before any theme or width change.
  await contents.executeJavaScript('document.fonts.ready.then(() => true)');
  await close();
  await closed();
  const baseline = await paint();
  await screenshot(contents, 'appearance-100');
  await openAppearance('100');
  await focusField('Text size');
  pressKey(contents, 'End');
  await expectField('Text size', '200');
  const enlarged = await paint();
  assert.equal(enlarged.replySize, baseline.replySize * 2, 'Open reply glyphs must grow');
  assert.equal(enlarged.inputSize, baseline.inputSize * 2, 'The open draft font must grow');
  assert.ok(enlarged.lines > baseline.lines, 'The same existing reply should rewrap');
  assert.equal(enlarged.column, baseline.column, 'Growing glyphs must not narrow the message column');
  assert.equal(enlarged.inputWidth, baseline.inputWidth, 'Growing glyphs must not narrow the composer');
  assert.equal(enlarged.draft, draft);
  await close();
  await closed();
  await expectDraft();
  await screenshot(contents, 'appearance-200');

  await openAppearance();
  await selectTheme('Dark');
  const beforeWidth = await paint();
  await editLength('32');
  await unapplied();
  await focusField('Reduce motion');
  pressKey(contents, 'Down');
  await expectField('Reduce motion', 'true');
  await expectPage(contents, 'setting-specific motion feedback', ({settings}) =>
    /reduce motion (?:setting )?saved/i.test(settings?.innerText) && !/\bSetting saved\./.test(settings?.innerText));
  await unapplied();
  assert.equal((await paint()).column, beforeWidth.column, 'An unapplied number must not change the transcript width');
  await screenshot(contents, 'appearance-width-unapplied');
  await close();
  await prompt(true);
  await screenshot(contents, 'appearance-width-confirm');
  await clickButton(contents, 'Continue editing');
  await noPrompt();
  await expectField('Chat line length', '32');
  await unapplied();

  // The backdrop is another dismissal path, not permission to lose the edit.
  mouseClick(contents, await expectPage(contents, 'a point outside the Settings dialog', ({settings}) => {
    const rect = settings?.getBoundingClientRect();
    return rect?.left > 8 ? {x: Math.floor(rect.left / 2), y: Math.floor(innerHeight / 2)} : null;
  }));
  await prompt(true);
  await clickButton(contents, 'Continue editing');
  await noPrompt();

  await expectPage(contents, 'Continue editing restores focus to Chat line length', ({settingsField}) =>
    document.activeElement === settingsField('Chat line length'));
  pressKey(contents, 'Escape');
  await prompt(true);
  await clickButton(contents, 'Discard');
  await closed();
  await expectDraft();
  assert.equal((await paint()).column, beforeWidth.column, 'Discard must retain the earlier width');

  await openAppearance();
  await expectField('Chat line length', '');
  await expectField('Reduce motion', 'true');
  await editLength('19');
  await clickButton(contents, 'General', 'settings');
  await prompt(false, true);
  pressKey(contents, 'Escape');
  await noPrompt();
  await expectField('Chat line length', '19');
  await editLength('32');
  await close();
  await prompt(true);
  await clickButton(contents, 'Apply');
  await closed();
  await expectDraft();
  const applied = await paint(2, beforeWidth.column);
  assert.ok(applied.column < beforeWidth.column, 'Applying 32 must narrow the reading column');
  assert.equal(applied.replySize, beforeWidth.replySize, 'Applying width must not change typography');

  await openAppearance();
  await expectField('Chat line length', '32');
  await expectField('Reduce motion', 'true');
  await expectTheme('Dark');
  await close();
  await closed();
  await expectDraft();
}
