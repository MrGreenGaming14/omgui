import assert from 'node:assert/strict';

export function interceptMessageBoxes(dialog) {
  const original = dialog.showMessageBox;
  const prompts = [];
  let armed = false;
  dialog.showMessageBox = (parent, options) => new Promise(resolve => {
    const respond = response => resolve({response, checkboxChecked: false});
    prompts.push({parent, options, respond});
    if (!armed) respond(0);
    armed = false;
  });
  return {
    prompts,
    restore() { dialog.showMessageBox = original; },
    arm() {
      assert.ok(!armed, 'A native permission response is already armed');
      armed = true;
      return prompts.length;
    },
  };
}
