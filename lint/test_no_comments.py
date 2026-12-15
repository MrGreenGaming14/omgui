import unittest

from no_comments import scan


def lines(path, text):
    return [line for _, line, message in scan([(path, text)]) if message.startswith('comment')]


class Comments(unittest.TestCase):
    def test_rust(self):
        self.assertEqual(lines('a.rs', 'let s = "// no";\nlet r = r#"/* no */"#;\nlet c = \'/\';\n'), [])
        self.assertEqual(lines('a.rs', "fn f<'a>(x: &'a str) {} // yes\n/* outer /* inner */ still */\n/// doc\n"), [1, 2, 3])
        self.assertEqual(lines('a.rs', 'let b = br"//"; let k = r#type; // yes\n'), [1])

    def test_go(self):
        self.assertEqual(lines('a.go', '//go:build linux\n\npackage a\nvar s = `//` + "/*" + string(\'/\')\n'), [])
        self.assertEqual(lines('a.go', 'package a // yes\n/* yes */\n'), [1, 2])
        self.assertEqual(lines('go.mod', 'require x v1 // indirect\nrequire y v1 // pinned for a bug\n'), [2])

    def test_typescript(self):
        self.assertEqual(lines('a.ts', 'const r = /\\/\\//g;\nconst t = `${a}//${b}`;\nconst s = "/* */";\n'), [])
        self.assertEqual(lines('a.tsx', 'const x = <a href="http://x">//text {"//"}</a>;\n'), [])
        self.assertEqual(lines('a.tsx', 'const x = <a>{/* yes */}</a>;\n'), [1])
        self.assertEqual(lines('a.ts', 'f(); // yes\n/** yes */\nexport {};\n'), [1, 2])
        self.assertEqual(lines('a.mjs', '#!/usr/bin/env node\nexport {};\n'), [])
        self.assertEqual(lines('a.tsx', '// Copyright (c) Meta Platforms, Inc. and affiliates.\nexport {};\n'), [])

    def test_shell(self):
        clean = '#!/bin/sh\necho "a # b" \'# c\' x#y ${#arr[@]} $#\nv="$(awk \'{gsub(/[" ]/,"")}\' f)"\n'
        self.assertEqual(lines('a.sh', clean), [])
        self.assertEqual(lines('a.sh', 'cat <<EOF\n# body\nEOF\necho ok # yes\n'), [4])
        self.assertEqual(lines('a.sh', 'x="${1:-$(mktemp "${T:-/tmp}/x")}" # yes\n'), [1])

    def test_yaml(self):
        clean = "a: 'b # c'\nb: \"x # y\"\nurl: http://x#frag\nnotes: |\n  ## heading\n  # also text\n"
        self.assertEqual(lines('a.yml', clean), [])
        self.assertEqual(lines('a.yml', 'a: b # yes\n# yes\n'), [1, 2])
        steps = 'steps:\n  - run: |\n      echo "# no"\n      # yes\n  - uses: x@v1 # yes\n'
        self.assertEqual(lines('a.yml', steps), [4, 5])

    def test_toml_css_python_html(self):
        self.assertEqual(lines('a.toml', 'a = "x # y"\nb = \'\'\'#\'\'\'\n'), [])
        self.assertEqual(lines('a.toml', 'a = 1 # yes\n'), [1])
        self.assertEqual(lines('a.css', 'a::after { content: "/* no */"; background: url(http://x); }\n/* yes */\n'), [2])
        self.assertEqual(lines('a.py', '#!/usr/bin/env python3\ns = "# no"\nx = 1  # yes\n'), [3])
        self.assertEqual(lines('a.html', '<!-- yes -->\n<script>\nconst s = "// no";\n// yes\n</script>\n'), [1, 4])


class Files(unittest.TestCase):
    def problems(self, path, text=''):
        return [message for _, _, message in scan([(path, text)])]

    def test_prose_documents_are_rejected_outside_fixtures(self):
        self.assertEqual(self.problems('docs/guide.md'), ['prose document; delete it'])
        self.assertEqual(self.problems('README.rst'), ['prose document; delete it'])
        self.assertEqual(self.problems('crates/x/tests/fixtures/notes.md'), [])

    def test_unknown_types_fail_closed(self):
        self.assertEqual(len(self.problems('crates/x/src/tile.rhai', '// x')), 1)

    def test_json_must_be_strict(self):
        self.assertEqual(self.problems('a.json', '{"a": 1}'), [])
        self.assertEqual(len(self.problems('tsconfig.json', '{\n  // x\n  "a": 1\n}')), 1)


if __name__ == '__main__':
    unittest.main()
