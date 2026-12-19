import assert from 'node:assert/strict';
import {test} from 'node:test';
import {scan} from './scan.ts';

function problems(path: string, text = '') {
  return scan([path], () => text, {comments: true, root: '.'}).problems;
}

function lines(path: string, text: string) {
  return problems(path, text).map(([, line, message]) => {
    assert.match(message, /^comment:/);
    return line;
  });
}

test('Rust raw strings, characters, lifetimes, nested blocks and docs', () => {
  assert.deepEqual(lines('a.rs', `let s = "// no";\nlet r = r#"/* no */"#;\nlet c = '/';\n`), []);
  assert.deepEqual(lines('a.rs', "fn f<'a>(x: &'a str) {} // yes\n/* outer /* inner */ still */\n/// doc\n"), [1, 2, 3]);
  assert.deepEqual(lines('a.rs', 'let b = br"//"; let k = r#type; // yes\n'), [1]);
});

test('Lean rejects line, nested and documentation comments but not quoted delimiters', () => {
  assert.deepEqual(lines('Proof.lean', `def f' := "-- text"\ndef «/-» := r#"a "--"#\n#eval '"'`), []);
  assert.deepEqual(lines('Proof.lean', "def f' := 1 -- note\n/-! outer /- nested -/\nend -/\n/-- documentation -/"), [1, 2, 4]);
  assert.match(problems('Proof.lean', '/- unclosed')[0][2], /unterminated block comment/);
});

test('TLA models and configurations distinguish primed variables and strings from comments', () => {
  for (const path of ['formal/Grants.tla', 'formal/Grants.cfg']) {
    assert.deepEqual(lines(path, `x' = "\\"(*" \\* note\n(* nested (* block *)\nend *)`), [1, 2]);
    assert.match(problems(path, '(* (* nested *)')[0][2], /unterminated block comment/);
  }
});

test('only attached CI and formal theorem documentation is exempt from the Lean comment ban', () => {
  const proof = '.github/ci/Proof.lean';
  const documented = '/-- Why this holds.\nWhat it does not prove. -/\ntheorem valid : True := by trivial';
  assert.deepEqual(lines(proof, documented), []);
  assert.deepEqual(lines('formal/Proof.lean', documented), []);
  assert.deepEqual(lines('formal/Proof.lean', '/-- Detached -/\ndef value := true'), [1]);
  assert.deepEqual(lines('formal/other/Proof.lean', documented), [1]);
  assert.deepEqual(lines('Proof.lean', documented), [1]);
  assert.deepEqual(lines(proof, '/-- Detached -/\ndef value := true\n-- note\ntheorem ok : True := by trivial'), [1, 3]);
  assert.deepEqual(lines(proof, '/- note -/\ntheorem valid : True := by trivial'), [1]);
});

test('Go build directives, raw strings and module annotations', () => {
  assert.deepEqual(lines('a.go', '//go:build linux\n\npackage a\nvar s = `//` + "/*" + string(\'/\')\n'), []);
  assert.deepEqual(lines('a.go', 'package a // yes\n/* yes */\n'), [1, 2]);
  assert.deepEqual(lines('go.mod', 'require x v1 // indirect\nrequire y v1 // pinned for a bug\n'), [2]);
});

test('TypeScript respects regex, templates, JSX, shebangs and legal notices', () => {
  assert.deepEqual(lines('a.ts', 'const r = /\\/\\//g;\nconst t = `${a}//${b}`;\nconst s = "/* */";\n'), []);
  assert.deepEqual(lines('a.tsx', 'const x = <a href="http://x">//text {"//"}</a>;\n'), []);
  assert.deepEqual(lines('a.tsx', 'const x = <a>{/* yes */}</a>;\n'), [1]);
  assert.deepEqual(lines('a.ts', 'f(); // yes\n/** yes */\nexport {};\n'), [1, 2]);
  assert.deepEqual(lines('a.mjs', '#!/usr/bin/env node\nexport {};\n'), []);
  assert.deepEqual(lines('a.tsx', '// Copyright (c) Meta Platforms, Inc. and affiliates.\nexport {};\n'), []);
});

test('shell quotes, parameters, nested commands and heredocs', () => {
  const clean = '#!/bin/sh\necho "a # b" \'# c\' x#y ${#arr[@]} $#\nv="$(awk \'{gsub(/[" ]/,"")}\' f)"\n';
  assert.deepEqual(lines('a.sh', clean), []);
  assert.deepEqual(lines('a.sh', 'cat <<EOF\n# body\nEOF\necho ok # yes\n'), [4]);
  assert.deepEqual(lines('a.sh', 'x="${1:-$(mktemp "${T:-/tmp}/x")}" # yes\n'), [1]);
  assert.deepEqual(lines('a.sh', "echo $'it\\'s # text' # yes"), [1]);
});

test('YAML literal blocks are data except workflow scripts', () => {
  const clean = "a: 'b # c'\nb: \"x # y\"\nurl: http://x#frag\nnotes: |\n  ## heading\n  # also text\n";
  assert.deepEqual(lines('a.yml', clean), []);
  assert.deepEqual(lines('a.yml', 'a: b # yes\n# yes\n'), [1, 2]);
  const steps = 'steps:\n  - run: |\n      echo "# no"\n      # yes\n  - uses: x@v1 # yes\n';
  assert.deepEqual(lines('a.yml', steps), [4, 5]);
});

test('TOML, CSS, Python and embedded HTML scripts and styles', () => {
  assert.deepEqual(lines('a.toml', `a = "x # y"\nb = '''#'''\n`), []);
  assert.deepEqual(lines('a.toml', 'a = 1 # yes\n'), [1]);
  assert.deepEqual(lines('a.css', 'a::after { content: "/* no */"; background: url(http://x); }\n/* yes */\n'), [2]);
  assert.deepEqual(lines('a.py', '#!/usr/bin/env python3\ns = "# no"\nx = 1  # yes\n'), [3]);
  assert.deepEqual(lines('a.py', `s = r'''\n# string\n'''\nprint(f"#{s}") # yes`), [4]);
  assert.deepEqual(lines('a.html', '<!-- yes -->\n<script>\nconst s = "// no";\n// yes\n</script>\n'), [1, 4]);
  assert.deepEqual(lines('a.html', '<style>\n/* yes */\n</style><script type="application/json">"//"</script>'), [2]);
});

test('prose documents are rejected outside fixtures', () => {
  for (const path of ['docs/guide.md', 'README.rst']) {
    assert.deepEqual(problems(path), [[path, 0, 'prose document; delete it']]);
  }
  assert.deepEqual(problems('crates/x/tests/fixtures/notes.md'), []);
  for (const path of ['AGENTS.md', 'README.md', 'SECURITY.md', '.agents/skills/verify.md', '.agents/skills/ci/plan.md']) {
    assert.deepEqual(problems(path), []);
  }
  for (const path of ['desktop/AGENTS.md', 'docs/README.md', 'docs/SECURITY.md', '.agents/skills.md', '.agents/skills/notes.rst', 'tooling/skills/verify.md']) {
    assert.notDeepEqual(problems(path), []);
  }
});

test('only the exact GitHub CODEOWNERS file is recognized and its comments remain banned', () => {
  assert.deepEqual(lines('.github/CODEOWNERS', '* @MrGreenGaming14\n/crates/omgui-updater/ @MrGreenGaming14\n'), []);
  assert.deepEqual(lines('.github/CODEOWNERS', '# owner\n* @MrGreenGaming14\n'), [1]);
  for (const path of ['CODEOWNERS', 'docs/CODEOWNERS', '.github/CODEOWNERS.example']) {
    assert.match(problems(path, '# owner\n')[0][2], /no comment rule/);
  }
});

test('license exemptions do not extend to code or unrelated text files', () => {
  assert.deepEqual(problems('LICENSE'), []);
  assert.deepEqual(problems('LICENSE-MIT.txt', '# notice'), []);
  assert.deepEqual(lines('LICENSE.ts', '// note'), [1]);
  assert.deepEqual(lines('notes.txt', '# note'), [1]);
  assert.match(problems('unknown')[0][2], /no comment rule/);
});

test('unknown file types fail closed', () => {
  assert.match(problems('crates/x/src/tile.rhai', '// x')[0][2], /no comment rule/);
  assert.match(problems('desktop/assets/icon.icns')[0][2], /no comment rule/);
});

test('JSON must be strict', () => {
  assert.deepEqual(problems('a.json', '{"a": 1}'), []);
  assert.match(problems('tsconfig.json', '{\n  // x\n  "a": 1\n}')[0][2], /not strict JSON/);
});
