import {strict as assert} from 'node:assert';
import {test} from 'node:test';
import {availableThemeId, contrastRatio, dependentThemes, isUserTheme, keyGroups, recipeKeys} from './themeAppearanceModel';

const choices = [
  {id: 'monochrome', name: 'Monochrome'},
  {id: 'monochrome-2', name: 'Alternate monochrome'},
  {id: 'grandchild', name: 'Grandchild', extends: 'child'},
  {id: 'child', name: 'Child', extends: 'monochrome'},
  {id: 'unrelated', name: 'Unrelated', extends: 'monochrome-2'},
];

test('derive valid IDs from display names without overwriting themes', () => {
  assert.equal(availableThemeId(' Mónochrome! ', choices), 'monochrome-3');
  assert.equal(availableThemeId('Dark', []), 'dark-2');
  assert.equal(availableThemeId('星空', [{id: 'theme', name: '星空'}]), 'theme-2');
});

test('Aurora Glass is a built-in, not a deletable or extendable user theme', () => {
  assert.equal(isUserTheme('omgui-aurora-glass'), false);
  assert.equal(isUserTheme('aurora-glass'), true);
  assert.equal(availableThemeId('Omgui Aurora Glass', []), 'omgui-aurora-glass-2');
});

test('deleting a parent warns about direct and transitive children only', () => {
  assert.deepEqual(dependentThemes('monochrome', choices).map(choice => choice.id), ['grandchild', 'child']);
});

test('the inspector can apply unset recipe fields and reset fields missing from resolved data', () => {
  const groups = keyGroups({'style.button.new_session.base.bg': '#fff000', 'color.accent': '#ffffff'}, {
    'style.button.new_session.hover.cut.top_right': '8',
    'window.ground.pattern.seed': '42',
  });
  assert.ok(groups.tokens.get('window.ground')?.includes('window.ground.gradient.stops'));
  assert.ok(groups.tokens.get('font')?.includes('font.ui.weight'));
  const fields = recipeKeys('style.button.new_session', 'hover', groups.recipes.get('style.button.new_session') ?? []);
  assert.ok(fields.includes('style.button.new_session.hover.cut.top_right'));
  assert.ok(fields.includes('style.button.new_session.hover.border'));
  assert.ok(!fields.includes('style.button.new_session.base.bg'));
  assert.deepEqual(recipeKeys('style.sidebar.list', 'base', []), [
    'style.sidebar.list.base.rail.color', 'style.sidebar.list.base.rail.width', 'style.sidebar.list.base.rail.gap',
  ]);
});

test('gallery contrast uses composited alpha rather than the unblended foreground', () => {
  assert.equal(contrastRatio('#ffffff', '#000000'), 21);
  assert.equal(contrastRatio('#ffffff00', '#000000'), 1);
  assert.ok(Math.abs(contrastRatio('#00000080', '#ffffff')! - 4.0041) < 0.001);
  assert.equal(contrastRatio('#ffffff', '#00000080'), null);
});
