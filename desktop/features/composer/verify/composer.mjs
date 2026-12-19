import assert from 'node:assert/strict';
import {appendFile, readFile} from 'node:fs/promises';
import {basename, join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const reasoner = 'example/reasoner';
const plain = 'example/plain';
const levels = ['low', 'medium', 'high'];
const prompt = 'Reply without using tools.';
const rolePrompt = `The active model role is now \`smol\`.\n\n${prompt}`;
const modelCommand = `/model ${reasoner}:medium`;
const reply = 'The composer request reached the local fixture.';
const commands = ['model', 'switch', 'effort'].map(name => ({name, source: 'builtin'}));
const models = [
  {provider: 'example', id: 'reasoner', name: 'Fixture Reasoner', reasoning: true, thinking: {efforts: levels}},
  {provider: 'example', id: 'plain', name: 'Fixture Plain', reasoning: false},
];
const log = () => join(process.env.OMGUI_SMOKE_ROOT, 'composer-rpc.jsonl');

async function serve() {
  const args = process.argv.slice(2);
  if (args[0] === 'config' && args[1] === 'path') {
    console.log(process.env.PI_CODING_AGENT_DIR);
    return;
  }
  if (args.includes('--help')) {
    console.log(`  --no-tools    Disable tools; load no MCP, extensions or custom tools
  --no-extensions    Disable extension discovery
  --no-lsp    Disable language servers
  --no-skills    Disable skills
  --no-prewalk    Disable prewalk
  --no-rules    Disable rules
  --no-context-files    Disable context files
  --no-title    Disable session titles
  --approval-mode=<value>    Session approval mode (always-ask|write)`);
    return;
  }
  if (!args.some(arg => arg === 'rpc' || arg === 'rpc-ui')) {
    if (args.includes('--version')) console.log('omp 19.4.4');
    return;
  }
  const argValue = name => args.find(arg => arg.startsWith(`${name}=`))?.slice(name.length + 1) ??
    (args.includes(name) ? args[args.indexOf(name) + 1] : undefined);
  const probe = args.includes('--no-session');
  const chat = argValue('--mode') === 'rpc-ui' && !probe;
  const sessionFile = argValue('--resume') ?? join(process.env.OMGUI_SMOKE_ROOT, `composer-fixture-${process.pid}.jsonl`);
  const sessionId = basename(sessionFile, '.jsonl');
  if (probe) assert.notEqual(process.cwd(), join(process.env.OMGUI_SMOKE_ROOT, 'orchard'),
    'Browsing a project draft must not run the OMP catalog probe in that project');
  let model = models.find(row => `${row.provider}/${row.id}` === argValue('--model')) ?? models[0];
  let effort = argValue('--thinking') ?? 'low';
  const emit = frame => console.log(JSON.stringify(frame));
  const trace = async frame => {
    if (chat) await appendFile(log(), `${JSON.stringify({...frame, sessionId})}\n`);
  };
  await trace({type: 'launch', cwd: process.cwd(), model: argValue('--model'), effort: argValue('--thinking')});
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const frame = JSON.parse(line);
    const {type, id} = frame;
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'set_dom_subscription') {
      emit({type: 'response', id, command: type, success: false, error: 'Unknown command: set_dom_subscription'});
    } else if (type === 'get_available_models') answer({models});
    else if (type === 'get_model_picker') {
      const rows = models.map(row => ({id: row.id, name: row.name, provider: row.provider, current: row === model,
        ...(row.reasoning ? {thinking: levels, thinkingLevel: effort} : {})}));
      answer({rows, total: rows.length});
    } else if (type === 'get_state') {
      answer({sessionId, sessionFile, isStreaming: false, model, dumpTools: [], thinkingLevel: effort,
        configuredThinkingLevel: effort, thinkingLevels: model.reasoning ? levels : []});
      if (chat) emit({type: 'available_commands_update', commands});
    } else if (type === 'get_available_commands') answer({commands});
    else if (type === 'get_available_thinking_levels') answer({levels: model.reasoning ? levels : []});
    else if (type === 'set_model') {
      model = models.find(row => row.provider === frame.provider && row.id === frame.modelId);
      assert.ok(model, `Unexpected model: ${frame.provider}/${frame.modelId}`);
      effort = frame.thinkingLevel ?? (model.reasoning ? 'low' : 'off');
      await trace(frame);
      answer(model);
      emit({type: 'config_update', model, thinkingLevel: effort, configuredThinkingLevel: effort});
    } else if (type === 'set_thinking_level') {
      assert.ok(model.reasoning && levels.includes(frame.level), `Unexpected effort: ${frame.level}`);
      effort = frame.level;
      await trace(frame);
      answer({thinkingLevel: effort, configuredThinkingLevel: effort});
    } else if (type === 'prompt') {
      await trace(frame);
      if (frame.message.trimEnd() === modelCommand) {
        model = models[0];
        effort = 'medium';
        answer({agentInvoked: false});
        emit({type: 'config_update', model, thinkingLevel: effort, configuredThinkingLevel: effort});
        emit({type: 'prompt_result', id, status: 'completed', agentInvoked: false});
      } else if (frame.message === '/rename') {
        answer({agentInvoked: false});
        emit({type: 'session_info_update', sessionId, title: 'Composer smoke chat'});
        emit({type: 'prompt_result', id, status: 'completed', agentInvoked: false});
      } else {
        assert.equal(frame.message, rolePrompt, 'Unexpected prompt; completing a value must not submit it');
        answer({agentInvoked: true});
        emit({type: 'agent_start'});
        emit({type: 'message_start', message: {role: 'user', content: prompt}});
        const message = {role: 'assistant'};
        emit({type: 'message_start', message});
        for (const event of [{type: 'text_start'}, {type: 'text_delta', delta: reply}, {type: 'text_end', content: reply}]) {
          emit({type: 'message_update', message, assistantMessageEvent: {...event, contentIndex: 0}});
        }
        emit({type: 'message_end', message: {...message, content: [{type: 'text', text: reply}]}});
        emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
      }
    } else answer({});
  }
}

export async function exerciseComposer(window, {chooseByKeyboard, chooseFromPicker, click, clickButton, evaluate, expectPage, press, screenshot, type, waitFor}) {
  const {webContents: contents} = window;
  const editor = ({composer}) => composer;
  const controlIs = ({sessionPicker}, name, value) => sessionPicker(name)?.innerText.includes(value);
  const control = (name, value) => expectPage(contents, `${name}: ${value}`, controlIs, name, value);
  async function chooseControl(name, value) {
    await click(contents, `the ${name} picker`, ({sessionPicker}, name) => sessionPicker(name), {args: [name],
      until: ({visible}) => [...document.querySelectorAll('[role="option"]')].some(visible)});
    await click(contents, `the named ${value} option`, ({visible}, value) => {
      const labels = '.astryx-selector-option :is(span, a, button) > span:first-child';
      return [...document.querySelectorAll('[role="option"]')].find(row =>
        visible(row) && [...row.querySelectorAll(labels)].some(label => label.textContent.trim() === value));
    }, {args: [value], until: controlIs, untilArgs: [name, value]});
  }
  async function palette(query, label) {
    await clickButton(contents, 'Command palette');
    await chooseFromPicker(contents, 'commandPalette', query, label, {until: ({commandPalette}) => !commandPalette});
  }
  async function enterComposer(text) {
    const focusedDraft = ({composer, ready}) => ready(composer) && document.activeElement === composer && {text: composer.value};
    const previous = await evaluate(contents, focusedDraft) ||
      await click(contents, 'the Message composer', editor, {until: focusedDraft});
    await press(contents, 'A', {in: editor, modifiers: ['control'], until: ({composer}, previous) =>
      document.activeElement === composer && composer.value === previous && composer.selectionStart === 0 &&
      composer.selectionEnd === previous.length, untilArgs: [previous.text]});
    if (text) await type(contents, 'the Message composer', editor, text, {until: draftIs, untilArgs: [text]});
    else await editDraft('Backspace', text);
  }
  const draftIs = ({composer}, text) => document.activeElement === composer && composer.value === text &&
    composer.selectionStart === text.length && composer.selectionEnd === text.length;
  const editDraft = (key, text) => press(contents, key, {in: editor, until: draftIs, untilArgs: [text]});
  async function capture(variant) {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await evaluate(contents, async () => {
      await Promise.all(document.getAnimations().filter(animation =>
        Number.isFinite(animation.effect?.getComputedTiming().endTime)).map(animation => animation.finished.catch(() => {})));
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    await screenshot(contents, variant);
  }
  const hasOption = (label, suffix = false) => expectPage(contents, `completion for ${label}`, ({visible}, label, suffix) =>
    [...document.querySelectorAll('.composer-suggestion-option')].some(row => visible(row) &&
      (suffix ? row.textContent.includes(label) : row.getAttribute('aria-label') === label)), label, suffix);
  const frames = async () => (await readFile(log(), 'utf8')).trim().split('\n').filter(Boolean).map(JSON.parse);

  async function compactToolbar(draft = false) {
    await expectPage(contents, 'chat controls above the box and model controls inside it', ({button, main, sessionPicker, ready}, draft) => {
      const composer = main.querySelector('.conversation-composer');
      const fields = composer.querySelector('.session-controls-fields');
      const mode = sessionPicker('Chat mode');
      const voice = button('Live voice', main);
      if (!mode || sessionPicker('Model role') || (!draft && (!voice || voice.innerText.trim()))) return false;
      const top = [mode, sessionPicker('Permissions'), button('Rules', main), button('Command palette', main)];
      const bottom = [sessionPicker('Model') ?? fields.querySelector('button')];
      if (voice) bottom.push(voice);
      if (ready(mode) && sessionPicker('Effort')) bottom.push(sessionPicker('Effort'));
      const bounds = composer.getBoundingClientRect();
      const inRow = (items, above) => {
        const first = items[0]?.getBoundingClientRect();
        if (!first) return false;
        const middle = (first.top + first.bottom) / 2;
        return items.every(item => {
          if (!item) return false;
          const box = item.getBoundingClientRect();
          return (above ? box.bottom <= bounds.top : composer.contains(item)) &&
            box.top < middle && middle < box.bottom &&
            [...item.querySelectorAll('*')].every(child => !child.clientWidth || child.scrollWidth <= child.clientWidth + 1);
        });
      };
      return !composer.querySelector('.session-controls-message')?.innerText.trim() &&
        fields.scrollWidth <= fields.clientWidth && inRow(top, true) && inRow(bottom, false);
    }, draft);
  }

  if (process.argv.includes('--composer-restart')) {
    await expectPage(contents, 'the saved chat with inactive mode controls', ({hasMessage, ready, sessionPicker, visible}, text) =>
      hasMessage(text) && visible(sessionPicker('Chat mode')) && !ready(sessionPicker('Chat mode')), reply);
    const resumeLayout = ({button, main, ready, visible}, width) => {
      if (innerWidth !== width) return false;
      const composer = main.querySelector('.conversation-composer');
      const fields = composer?.querySelector('.session-controls-fields');
      const voice = button('Live voice', composer);
      if (!visible(fields) || !fields.innerText.includes('Plain') || !ready(fields.querySelector('button')) || !visible(voice)) return false;
      const model = fields.getBoundingClientRect();
      const mic = voice.getBoundingClientRect();
      return !button('Resume session', composer) &&
        Math.abs(model.top + model.bottom - mic.top - mic.bottom) <= 2 && fields.scrollWidth <= fields.clientWidth;
    };
    for (const width of [420, 1280]) {
      window.setContentSize(width, 800);
      await expectPage(contents, `aligned model and voice controls at ${width}`, resumeLayout, width);
      await capture(`composer-resume-${width}`);
    }
    await click(contents, 'the saved model', ({main}) => main.querySelector('.conversation-composer .session-controls-fields button'),
      {until: ({ready, sessionPicker, visible}) => ready(sessionPicker('Chat mode')) &&
        [...document.querySelectorAll('[role="option"]')].some(row => visible(row) && row.innerText.includes('Fixture Reasoner'))});
    await capture('composer-models');
    await press(contents, 'Escape', {in: () => document.activeElement,
      until: ({sessionPicker}) => sessionPicker('Model')?.getAttribute('aria-expanded') === 'false'});
    await compactToolbar();
    await capture('composer-reopened');
    return;
  }

  await expectPage(contents, 'the fresh omp composer', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  await control('Model', 'Fixture Reasoner');
  await chooseControl('Effort', 'Medium');
  await palette('effort high', 'Effort: High');
  await control('Effort', 'High');
  await capture('composer-new');
  await enterComposer('/effort me');
  await hasOption('medium', true);
  await editDraft('Tab', '/effort medium ');
  await editDraft('Enter', '');
  await control('Effort', 'Medium');

  await palette('projects', 'Open Projects tile');
  await clickButton(contents, 'Open', null, {until: ({button, ready, visible}, folder) => {
    const project = document.querySelector('[aria-label="Project Orchard"]');
    return visible(project) && project.innerText.includes(folder) && ready(button('New chat', project));
  }, untilArgs: [join(process.env.OMGUI_SMOKE_ROOT, 'orchard')]});
  await chooseByKeyboard(contents, 'New chat', null, {until: ({composer, main, ready}) =>
    ready(composer) && main.querySelector('.session-context-project')?.textContent === 'Orchard'});
  await control('Model', 'Fixture Reasoner');
  await control('Effort', 'High');
  await enterComposer('/role plan');
  await editDraft('Tab', '/role plan ');
  await editDraft('Enter', '');
  await control('Effort', 'Medium');
  await control('Chat mode', 'Normal');
  await chooseControl('Effort', 'High');
  await chooseControl('Chat mode', 'Plan');
  await chooseControl('Chat mode', 'Normal');
  await clickButton(contents, 'Rules', 'main', {until: ({visible}) => {
    const rules = document.querySelector('dialog[open] section[aria-label="Rules"]');
    return visible(rules) && rules.textContent.includes('Project: Orchard') && rules.textContent.includes('files omp actually loaded');
  }});
  await capture('composer-rules');
  await press(contents, 'Escape', {in: () => document.activeElement.closest('dialog[open]') && document.activeElement,
    until: ({composer, visible}) => visible(composer) && !document.querySelector('dialog[open][aria-label="Configs"]')});
  await expectPage(contents, 'a compact effort value without a role picker', ({sessionPicker}) =>
    !sessionPicker('Model role') && sessionPicker('Effort')?.innerText.trim() === 'High');
  await compactToolbar(true);
  await capture('composer-project');
  await clickButton(contents, 'Start session', 'main', {until: ({button, main, ready}) =>
    !button('Start session', main) && ready(main.querySelector('[aria-label="Session controls"]'))});
  await control('Effort', 'High');
  await compactToolbar();
  await capture('composer-live');
  const launches = (await frames()).filter(frame => frame.type === 'launch');
  assert.equal(launches.length, 1, 'Only the requested chat should launch in rpc-ui mode');
  const [launch] = launches;
  const chatFrames = async () => (await frames()).filter(frame => frame.sessionId === launch.sessionId);
  assert.equal(launch.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'orchard'));
  assert.equal(launch.model, reasoner);
  assert.equal(launch.effort, 'high');
  await chooseControl('Chat mode', 'Plan');
  await expectPage(contents, 'the journal-backed Plan mode is shown', ({main, visible}) =>
    visible(main.querySelector('.session-context-mode')) && main.querySelector('.session-context-mode').textContent.includes('Plan'));
  await chooseControl('Chat mode', 'Normal');
  await expectPage(contents, 'the chat context no longer shows Plan mode', ({main, visible}) =>
    main && !visible(main.querySelector('.session-context-mode')));

  await enterComposer('/mode');
  await hasOption('/model');
  await editDraft('Tab', '/model ');
  await hasOption(plain, true);
  await hasOption(reasoner, true);
  const completion = await press(contents, 'Tab', {in: editor, until: ({composer}) =>
    document.activeElement === composer && /^\/model example\/(plain|reasoner) $/.test(composer.value) && composer.value});
  await expectPage(contents, 'caret at the end of the completed model', draftIs, completion);
  await enterComposer('/model e');
  await editDraft('Backspace', '/model ');
  await hasOption(reasoner, true);
  await capture('composer-completion');

  await enterComposer('/role sm');
  await hasOption('smol', true);
  await editDraft('Tab', '/role smol ');
  await enterComposer('/switch example/rea');
  await hasOption(reasoner, true);
  await editDraft('Tab', `/switch ${reasoner} `);
  await enterComposer('/effort hi');
  await hasOption('high', true);
  await editDraft('Tab', '/effort high ');

  await enterComposer(`/model ${reasoner}:med`);
  await hasOption('medium', true);
  await editDraft('Tab', `${modelCommand} `);
  await press(contents, 'Enter', {in: editor, until: controlIs, untilArgs: ['Effort', 'Medium']});
  const search = ({commandPalette}) => commandPalette?.querySelector('input');
  await clickButton(contents, 'Command palette', null, {until: ({commandPalette}) =>
    document.activeElement === commandPalette?.querySelector('input')});
  await type(contents, 'the palette search', search, 'effort', {until: ({button, commandPalette, ready}) =>
    ready(button('Effort: Low', commandPalette)) && ready(button('Effort: High', commandPalette))});
  await capture('composer-live-palette');
  await press(contents, 'Down', {in: search, until: ({button, commandPalette}) =>
    document.activeElement === button('Effort: Low', commandPalette)});
  await press(contents, 'Enter', {in: ({button, commandPalette}) => button('Effort: Low', commandPalette),
    until: controlIs, untilArgs: ['Effort', 'Low']});
  assert.equal((await chatFrames()).findLast(frame => frame.type === 'set_thinking_level')?.level, 'low');

  await enterComposer('/role smol');
  await editDraft('Tab', '/role smol ');
  await press(contents, 'Enter', {in: editor, until: controlIs, untilArgs: ['Model', 'Fixture Plain']});
  const role = (await chatFrames()).findLast(frame => frame.type === 'set_model');
  assert.equal(role?.role, 'smol');
  assert.equal(role?.modelId, 'plain');
  await expectPage(contents, 'the non-reasoning model does not expose stale effort choices', ({ready, sessionPicker}) =>
    !ready(sessionPicker('Effort')));
  await enterComposer(prompt);
  await press(contents, 'Enter', {in: editor, until: ({hasMessage}, reply) => hasMessage(reply), untilArgs: [reply]});
  const delivered = await waitFor(async () => {
    const messages = (await chatFrames()).filter(frame => frame.type === 'prompt');
    return messages.length >= 3 && messages.map(frame => frame.message.trimEnd());
  }, () => 'The adapter did not request its automatic title after the first agent turn');
  assert.deepEqual(delivered, [modelCommand, rolePrompt, '/rename'],
    'Only the submitted model command, the real prompt, and the adapter’s automatic rename may be sent');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
