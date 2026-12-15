import json
import tempfile
import unittest
from pathlib import Path

from imports import LINT, scan


class Imports(unittest.TestCase):
    def setUp(self):
        self.policy = json.loads((LINT / 'imports.json').read_text(encoding='utf-8'))
        self.policy['allow'] = {}
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def scan(self, files):
        return scan(files.items(), self.policy, self.root)

    def test_whitelist_does_not_override_layers(self):
        renderer = 'desktop/features/alpha/renderer'
        host = 'desktop/features/beta/host'
        path = f'{renderer}/index.ts'
        self.policy['allow'][renderer] = [host]
        files = {
            path: "import type {A} from '../../beta/host/api';\nimport '../../beta/host/api';",
            f'{host}/api/index.ts': '',
        }
        problems, _ = self.scan(files)
        self.assertEqual([(p, line) for p, line, _ in problems], [(path, 1), (path, 2)])
        self.assertTrue(all('renderer cannot import host' in problem for _, _, problem in problems))
        self.policy['typeOnlyAcross'] = [['renderer', 'host']]
        self.assertEqual(self.scan(files)[0], problems[1:])

    def test_runtime_packages_allow_type_imports_and_tests_only(self):
        path = 'desktop/features/alpha/shared/model.ts'
        problems, _ = self.scan({
            path: "import {readFile} from 'node:fs';\n"
                  "import type {BrowserWindow} from 'electron';\n"
                  "export type {WebContents} from 'electron';\n"
                  "import {type Stats, type Dir} from 'fs';\n"
                  "export {type Dirent} from 'node:fs';\n"
                  "type FileHandle = import('node:fs/promises').FileHandle;\n"
                  "import fs, {type Stats} from 'fs';\n"
                  "export {type Dirent, realpath as resolve} from 'fs/promises';\n"
                  "import {} from 'electron';",
            path.replace('.ts', '.test.ts'): "import 'node:fs'; require('electron');",
        })
        self.assertEqual(problems, [
            (path, 1, "shared cannot import runtime package 'node:fs'"),
            (path, 7, "shared cannot import runtime package 'fs'"),
            (path, 8, "shared cannot import runtime package 'fs/promises'"),
            (path, 9, "shared cannot import runtime package 'electron'"),
        ])

    def test_cross_feature_edges_must_be_listed(self):
        source = 'desktop/features/alpha/renderer'
        target = 'desktop/features/beta/shared'
        path = f'{source}/main.ts'
        files = {path: "import '../../beta/shared/model';", f'{target}/model.ts': ''}
        problems, observed = self.scan(files)
        self.assertEqual(observed, {source: [target]})
        self.assertEqual(problems, [(path, 1, f"{source} cannot import {target}: '../../beta/shared/model' (not in allow)")])
        self.policy['allow'][source] = ['desktop/features/*/shared']
        self.assertEqual(self.scan(files), ([], observed))

    def test_same_feature_uses_layers_without_whitelist(self):
        feature = 'desktop/features/alpha'
        problems, observed = self.scan({
            f'{feature}/renderer/view.tsx': "import '../shared/model';",
            f'{feature}/shared/model.ts': "import '../renderer/view';",
        })
        self.assertEqual(problems, [(f'{feature}/shared/model.ts', 1,
                                     f"shared cannot import renderer: '../renderer/view' ({feature}/renderer)")])
        self.assertEqual(observed, {})

    def test_missing_relative_target_and_unowned_file(self):
        source = 'desktop/features/alpha/renderer/index.ts'
        outside = 'desktop/missing.ts'
        problems, _ = self.scan({source: "import './missing';", outside: ''})
        self.assertEqual(problems, [
            (source, 1, "import does not resolve: './missing'"),
            (outside, 1, 'file is outside every module; add it to lint/imports.json'),
        ])

    def test_dynamic_imports_requires_and_literal_urls(self):
        source = 'desktop/features/alpha/renderer/index.tsx'
        problems, _ = self.scan({source: "const component = <div>require('./jsx-text')</div>;\n"
                                         "await import(`./dynamic`);\n"
                                         "require('./commonjs');\n"
                                         "new URL('asset.css?raw#section', import.meta.url);\n"
                                         "tsImport('./loaded.ts', import.meta.url);\n"
                                         "import legacy = require('./legacy');\n"
                                         "await import(variable);\n"
                                         "new URL('./ignored', other.url);\n"
                                         "tsImport('./ignored-too', other.url);"})
        self.assertEqual(problems, [(source, line, f'import does not resolve: {specifier!r}')
                                    for line, specifier in enumerate(('./dynamic', './commonjs',
                                                                     'asset.css?raw#section', './loaded.ts', './legacy'), 2)])

    def test_directories_and_repository_fixtures(self):
        source = 'desktop/features/alpha/renderer/index.ts'
        (self.root / 'desktop/features/beta/host').mkdir(parents=True)
        (self.root / 'crates/demo').mkdir(parents=True)
        (self.root / 'crates/demo/fixture.json').write_text('{}', encoding='utf-8')
        problems, observed = self.scan({source: "new URL('../../beta/host/', import.meta.url);\n"
                                               "import '../../../../crates/demo/fixture';\n"
                                               "new URL('../../../../crates/missing/', import.meta.url);"})
        self.assertEqual([(line, message) for _, line, message in problems if 'not in allow' not in message], [
            (1, "renderer cannot import host: '../../beta/host/' (desktop/features/beta/host)"),
            (3, "import does not resolve: '../../../../crates/missing/'"),
        ])
        self.assertEqual(observed, {'desktop/features/alpha/renderer': ['desktop/features/beta/host']})


if __name__ == '__main__':
    unittest.main()
