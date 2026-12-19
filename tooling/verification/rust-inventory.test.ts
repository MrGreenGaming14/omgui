import assert from 'node:assert/strict';
import {test, type TestContext} from 'node:test';
import {runners} from './platforms.ts';
import {repository} from './repository.ts';
import {rustInventory} from './rust-inventory.ts';

function inventory(t: TestContext, sources: Record<string, string>) {
  const files = {
    'Cargo.toml': '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n',
    'src/lib.rs': '',
    ...sources,
  };
  const {root} = repository(t, files);
  return rustInventory(root, new Set(Object.keys(files)));
}

test('integration binaries require evidence only where at least one automatic test can run', t => {
  const rust = inventory(t, {
    'tests/mixed.rs': `#![cfg(not(target_os = "macos"))]
      #[cfg(all(unix, not(any(windows, target_os = "ios")),))]
      #[tokio::test] async fn linux() {}
      #[cfg(windows)] #[test] #[ignore = "needs [foo]"] fn manual() {}`,
    'tests/union.rs': `#[cfg(windows)] #[test] fn pc() {}
      #[cfg(unix)] mod unix_tests {
        #[test] #[cfg(not(target_os = "linux"))] fn apple() {}
      }`,
    'tests/never.rs': '#[test] #[cfg(not(any(unix, windows)))] fn elsewhere() {}',
    'tests/other.rs': '#![cfg(all(unix, windows))]\n#[test] fn other() {}',
    'tests/unknown.rs': '#[test] #[cfg(not(any(feature = "optional", windows)))] fn optional() {}',
  });
  const targets = Object.fromEntries(rust.targets.filter(target => target.stage === 'integrations')
    .map(target => [target.name, target.platforms.slice().sort()]));
  const apple = runners.macos ? ['macos'] : [];
  assert.deepEqual(targets, {mixed: ['linux'], union: [...apple, 'windows'], unknown: ['linux', ...apple]});
  const unsupported = ['tests/never.rs::elsewhere', 'tests/other.rs'];
  if (!runners.macos) unsupported.push('tests/union.rs::apple');
  assert.deepEqual(rust.unsupported.sort(), unsupported);
  assert.deepEqual(rust.manual, [{path: 'tests/mixed.rs::manual', reason: 'Manual: needs [foo]'}]);
});

test('conditional ignores need explicit reasons even alongside passing tests', t => {
  const rust = inventory(t, {
    'tests/bare.rs': '#[test] fn active() {} #[test] #[cfg_attr(unix, ignore)] fn hidden() {}',
    'tests/blank.rs': '#[cfg_attr(feature = "live", ignore = "   ")] #[test] fn hidden() {}',
    'tests/escaped.rs': '#[test] #[ignore = "\\t\\n\\u{20}"] fn hidden() {}',
    'tests/reason.rs': `#[test] #[cfg_attr(any(unix, windows), allow(dead_code), cfg_attr(unix, ignore = r#"[foo], (bar)"#))]
      fn partial() {}`,
    'tests/full.rs': '#[test] #[cfg_attr(not(any()), ignore = "live service")] fn full() {}',
  });
  assert.deepEqual(rust.invalid, new Set(['tests/bare.rs', 'tests/blank.rs', 'tests/escaped.rs']));
  assert.deepEqual(rust.manualOnly, new Set(['tests/full.rs']));
  assert.deepEqual(rust.targets.find(target => target.name === 'reason')?.platforms, ['windows']);
  assert.deepEqual(rust.manual, [
    {path: 'tests/reason.rs::partial', reason: 'Manual: [foo], (bar)'},
    {path: 'tests/full.rs::full', reason: 'Manual: live service'},
  ]);
});

test('ignored roots still require evidence for automatic tests in modules and unresolved includes', t => {
  const live = '#[test] #[ignore = "needs a service"] fn live() {}';
  const rust = inventory(t, {
    'tests/mixed.rs': `${live} #[path = "common/helper.rs"] mod helper;`,
    'tests/common/helper.rs': '#[path = "cases.rs"] mod cases;',
    'tests/common/cases.rs': '#[cfg(windows)] #[test] fn automatic() {}',
    'tests/generated.rs': `${live} include!(concat!(env!("OUT_DIR"), "/tests.rs"));`,
  });
  assert.deepEqual(rust.targets.find(target => target.name === 'mixed')?.platforms, ['windows']);
  assert.ok(rust.targets.some(target => target.name === 'generated'));
});

test('raw C strings cannot inject test attributes or mask module imports', t => {
  const rust = inventory(t, {
    'tests/outer.rs': `const DATA: &CStr = cr##"a " #[test] #[ignore] fn fake() {} "##;
      #[path = "inner/cases.rs"] mod cases;`,
    'tests/inner/cases.rs': '#[test] #[cfg(target_os = "linux")] fn real() {}',
  });
  assert.deepEqual(rust.tests, new Set(['tests/inner/cases.rs']));
  assert.deepEqual(rust.targets.find(target => target.name === 'outer')?.platforms, ['linux']);
  assert.equal(rust.claims.get('tests/inner/cases.rs'), 'cargo:sample:integrations');
});
