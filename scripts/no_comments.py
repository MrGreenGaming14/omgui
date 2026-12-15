#!/usr/bin/env python3
"""Fail when a tracked file holds a comment or a prose document (Markdown, reStructuredText, AsciiDoc)."""
import argparse
import html.parser
import io
import json
import os
import re
import subprocess
import sys
import tokenize
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
DOCUMENTS = {'.md', '.mdx', '.markdown', '.rst', '.adoc', '.asciidoc'}
OPAQUE = {
    '.png', '.webp', '.gif', '.jpg', '.jpeg', '.ico', '.icns', '.svg', '.ttf', '.woff', '.woff2',
    '.pptx', '.webm', '.mp4', '.bin', '.db', '.jsonl',
}
GENERATED = {'Cargo.lock', 'package-lock.json', 'go.sum'}
OWNED_BY_TOOLS = {'crates/omgui-ci-features/Cargo.toml'}
NOTICES = {
    '// Copyright (c) Meta Platforms, Inc. and affiliates.',
    '// Brand artwork: @lobehub/icons-static-svg 1.107.0 (MIT; see LICENSE-LobeHub).',
    '// Lucide glyphs (ISC).',
    '// Lucide glyph (ISC).',
}
GO_BUILD = re.compile(r'//go:build \S')
JS = {'.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs'}
LANGUAGES = {
    '.rs': 'rust', '.go': 'go', '.py': 'python', '.toml': 'toml', '.yml': 'yaml', '.yaml': 'yaml',
    '.sh': 'shell', '.bash': 'shell', '.css': 'css', '.html': 'html', '.json': 'json',
    '.webmanifest': 'json', '.txt': 'hash', **{s: 'js' for s in JS},
}
NAMES = {'go.mod': 'go', '.gitignore': 'hash', '.gitattributes': 'hash'}


class LexError(ValueError):
    pass


def language(path):
    p = PurePosixPath(path)
    if p.name in NAMES:
        return NAMES[p.name]
    if p.name.startswith('LICENSE') and p.suffix in ('', '.txt'):
        return 'opaque'
    if p.suffix.lower() in OPAQUE:
        return 'opaque'
    return LANGUAGES.get(p.suffix.lower())


def exempt(path):
    p = PurePosixPath(path)
    return 'fixtures' in p.parts or p.name in GENERATED or path in OWNED_BY_TOOLS


def line_of(text, offset):
    return text.count('\n', 0, offset) + 1


def spans_to_lines(text, spans, base=0):
    return [(base + line_of(text, a), text[a:b]) for a, b in spans]


def rust(text):
    spans, i, n = [], 0, len(text)
    raw = re.compile(r'(?:b|c)?r(#*)"')
    char = re.compile(r"(\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'")
    word = lambda k: k > 0 and (text[k - 1].isalnum() or text[k - 1] == '_')
    while i < n:
        c = text[i]
        if text.startswith('//', i):
            j = text.find('\n', i)
            j = n if j < 0 else j
            spans.append((i, j))
            i = j
        elif text.startswith('/*', i):
            depth, j = 1, i + 2
            while depth:
                if j >= n:
                    raise LexError(f'unterminated block comment on line {line_of(text, i)}')
                if text.startswith('/*', j):
                    depth, j = depth + 1, j + 2
                elif text.startswith('*/', j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            spans.append((i, j))
            i = j
        elif (m := raw.match(text, i)) and not word(i):
            close = '"' + m[1]
            j = text.find(close, m.end())
            if j < 0:
                raise LexError(f'unterminated raw string on line {line_of(text, i)}')
            i = j + len(close)
        elif c == '"' or (c in 'bc' and text.startswith('"', i + 1) and not word(i)):
            i = quoted(text, i + (1 if c == '"' else 2), '"')
        elif c == "'" or (c == 'b' and text.startswith("'", i + 1) and not word(i)):
            m = char.match(text, i + (1 if c == "'" else 2))
            i = m.end() if m else i + 1
        elif c.isalnum() or c == '_':
            while i < n and (text[i].isalnum() or text[i] == '_'):
                i += 1
        else:
            i += 1
    return spans


def quoted(text, i, quote, multiline=True):
    n = len(text)
    while i < n and text[i] != quote:
        if text[i] == '\n' and not multiline:
            raise LexError(f'unterminated string on line {line_of(text, i)}')
        i += 2 if text[i] == '\\' else 1
    if i >= n:
        raise LexError('unterminated string')
    return i + 1


def c_like(text, line_comments, quotes, raw=None):
    spans, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if line_comments and text.startswith('//', i):
            j = text.find('\n', i)
            j = n if j < 0 else j
            spans.append((i, j))
            i = j
        elif text.startswith('/*', i):
            j = text.find('*/', i + 2)
            if j < 0:
                raise LexError(f'unterminated block comment on line {line_of(text, i)}')
            spans.append((i, j + 2))
            i = j + 2
        elif raw and c == raw:
            j = text.find(raw, i + 1)
            if j < 0:
                raise LexError(f'unterminated raw string on line {line_of(text, i)}')
            i = j + 1
        elif c in quotes:
            i = quoted(text, i + 1, c, multiline=False)
        else:
            i += 1
    return spans


def go(text):
    return c_like(text, True, '"\'', '`')


def css(text):
    return c_like(text, False, '"\'')


def toml(text):
    spans, i, n = [], 0, len(text)
    while i < n:
        if text.startswith('"""', i) or text.startswith("'''", i):
            close = text[i:i + 3]
            j = i + 3
            while not text.startswith(close, j):
                if j >= n:
                    raise LexError(f'unterminated string on line {line_of(text, i)}')
                j += 2 if close == '"""' and text[j] == '\\' else 1
            i = j + 3
            while text.startswith(close[0], i):
                i += 1
        elif text[i] == '"':
            i = quoted(text, i + 1, '"', multiline=False)
        elif text[i] == "'":
            j = text.find("'", i + 1)
            if j < 0:
                raise LexError(f'unterminated string on line {line_of(text, i)}')
            i = j + 1
        elif text[i] == '#':
            j = text.find('\n', i)
            j = n if j < 0 else j
            spans.append((i, j))
            i = j
        else:
            i += 1
    return spans


def python(text):
    found = []
    try:
        for tok in tokenize.generate_tokens(io.StringIO(text).readline):
            if tok.type == tokenize.COMMENT:
                found.append((tok.start[0], tok.string))
    except (tokenize.TokenError, SyntaxError) as error:
        raise LexError(str(error)) from error
    return found


HEREDOC = re.compile(r'<<(-?)[ \t]*(["\']?)([A-Za-z_][A-Za-z0-9_]*)\2')


class Shell:
    def __init__(self, text):
        self.text, self.n, self.spans, self.heredocs = text, len(text), [], []

    def fail(self, what, i):
        raise LexError(f'unterminated {what} on line {line_of(self.text, i)}')

    def command(self, i, close=False):
        text, start, depth, word_start = self.text, i, 0, True
        while i < self.n:
            c = text[i]
            if c == '\n':
                i, word_start = self.bodies(i + 1), True
                continue
            if close and c == ')' and depth == 0:
                return i + 1
            if c == '\\':
                i, word_start = i + 2, False
            elif c == "'":
                i, word_start = self.single(i + 1), False
            elif c == '"':
                i, word_start = self.double(i + 1), False
            elif c == '`':
                i, word_start = self.backtick(i + 1), False
            elif c == '$':
                i, word_start = self.dollar(i), False
            elif c == '#' and word_start:
                j = text.find('\n', i)
                j = self.n if j < 0 else j
                self.spans.append((i, j))
                i = j
            elif c == '<' and (m := HEREDOC.match(text, i)):
                self.heredocs.append((m[3], m[1] == '-'))
                i, word_start = m.end(), False
            else:
                depth += (c == '(') - (c == ')')
                word_start = c in ' \t;&|()'
                i += 1
        if close:
            self.fail('command substitution', start)
        return i

    def bodies(self, i):
        for delimiter, tabs in self.heredocs:
            while i < self.n:
                j = self.text.find('\n', i)
                j = self.n if j < 0 else j
                line = self.text[i:j]
                i = j + 1
                if (line.lstrip('\t') if tabs else line) == delimiter:
                    break
        self.heredocs = []
        return i

    def dollar(self, i):
        text = self.text
        if text.startswith('$((', i):
            return self.arithmetic(i + 3)
        if text.startswith('$(', i):
            return self.command(i + 2, close=True)
        if text.startswith('${', i):
            return self.parameter(i + 2)
        if text.startswith("$'", i):
            return quoted(text, i + 2, "'")
        if text.startswith('$"', i):
            return self.double(i + 2)
        return i + (2 if text.startswith('$#', i) else 1)

    def single(self, i):
        j = self.text.find("'", i)
        if j < 0:
            self.fail('single quote', i)
        return j + 1

    def double(self, i):
        start = i
        while i < self.n:
            c = self.text[i]
            if c == '"':
                return i + 1
            if c == '\\':
                i += 2
            elif c == '$':
                i = self.dollar(i)
            elif c == '`':
                i = self.backtick(i + 1)
            else:
                i += 1
        self.fail('double quote', start)

    def backtick(self, i):
        start = i
        while i < self.n:
            if self.text[i] == '`':
                return i + 1
            i += 2 if self.text[i] == '\\' else 1
        self.fail('backtick', start)

    def parameter(self, i):
        start = i
        while i < self.n:
            c = self.text[i]
            if c == '}':
                return i + 1
            if c == '\\':
                i += 2
            elif c == "'":
                i = self.single(i + 1)
            elif c == '"':
                i = self.double(i + 1)
            elif c == '$':
                i = self.dollar(i)
            elif c == '`':
                i = self.backtick(i + 1)
            else:
                i += 1
        self.fail('parameter expansion', start)

    def arithmetic(self, i):
        start, depth = i, 0
        while i < self.n:
            c = self.text[i]
            if c == ')' and depth == 0 and self.text.startswith('))', i):
                return i + 2
            if c == '$':
                i = self.dollar(i)
                continue
            depth += (c == '(') - (c == ')')
            i += 1
        self.fail('arithmetic expansion', start)


def shell(text):
    lexer = Shell(text)
    lexer.command(0)
    return lexer.spans


BLOCK_SCALAR = re.compile(r'(?:^|[:\-][ \t]|^-[ \t]*)[|>][+\-]?[1-9]?[ \t]*$')
RUN_KEY = re.compile(r'^(?:-[ \t]+)?run:[ \t]')


def yaml(text):
    found, block, lines = [], None, text.split('\n')

    def flush():
        if block and block[1] and block[2]:
            start, body = block[2][0][0], block[2]
            width = min(len(t) - len(t.lstrip(' ')) for _, t in body if t.strip())
            script = '\n'.join(t[width:] for _, t in body)
            found.extend(spans_to_lines(script, shell(script), start - 1))

    for number, line in enumerate(lines, 1):
        content = line.lstrip(' ')
        indent = len(line) - len(content)
        if block is not None:
            if not content.strip() or indent > block[0]:
                block[2].append((number, line))
                continue
            flush()
            block = None
        code, comment = yaml_line(line, indent)
        if comment is not None:
            found.append((number, line[comment:]))
        if BLOCK_SCALAR.search(code.rstrip()):
            block = (indent, bool(RUN_KEY.match(content)), [])
    flush()
    return found


def yaml_line(line, indent):
    i, n, quote, value_start = indent, len(line), None, True
    while i < n:
        c = line[i]
        if quote == "'":
            if c == "'" and line.startswith("''", i):
                i += 2
                continue
            if c == "'":
                quote = None
        elif quote == '"':
            if c == '\\':
                i += 2
                continue
            if c == '"':
                quote = None
        elif c in '\'"' and value_start:
            quote = c
        elif c == '#' and (i == indent or line[i - 1] in ' \t'):
            return line[:i], i
        elif c in ' \t':
            pass
        else:
            value_start = c in '[{,' or (c in ':-' and line[i + 1:i + 2] in ('', ' ', '\t'))
        i += 1
    return line, None


def hash_lines(text):
    return [(number, line) for number, line in enumerate(text.split('\n'), 1) if line.lstrip().startswith('#')]


class Html(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=False)
        self.comments, self.scripts, self.styles, self.inside = [], [], [], None

    def handle_comment(self, data):
        self.comments.append((self.getpos()[0], f'<!--{data}-->'))

    def handle_starttag(self, tag, attrs):
        kind = dict(attrs).get('type')
        if tag == 'script' and kind in (None, 'module', 'text/javascript'):
            self.inside = 'script'
        elif tag == 'style':
            self.inside = 'style'

    def handle_endtag(self, tag):
        self.inside = None

    def handle_data(self, data):
        if self.inside == 'script':
            self.scripts.append((self.getpos()[0], data))
        elif self.inside == 'style':
            self.styles.append((self.getpos()[0], data))


def javascript(sources):
    if not sources:
        return []
    helper = Path(__file__).with_name('no_comments_js.mjs')
    payload = json.dumps([{'path': p, 'text': t, 'line': base} for p, t, base in sources])
    run = subprocess.run(['node', str(helper)], input=payload, capture_output=True, text=True, cwd=ROOT)
    if run.returncode:
        raise SystemExit(f'no_comments_js.mjs failed:\n{run.stderr}')
    return json.loads(run.stdout)


def comments(path, text, kind):
    if kind == 'rust':
        return spans_to_lines(text, rust(text))
    if kind == 'go':
        return spans_to_lines(text, go(text))
    if kind == 'css':
        return spans_to_lines(text, css(text))
    if kind == 'toml':
        return spans_to_lines(text, toml(text))
    if kind == 'shell':
        return spans_to_lines(text, shell(text))
    if kind == 'python':
        return python(text)
    if kind == 'yaml':
        return yaml(text)
    if kind == 'hash':
        return hash_lines(text)
    raise AssertionError(kind)


def allowed(path, kind, line, body):
    body = body.strip()
    if line == 1 and body.startswith('#!'):
        return True
    if kind == 'go' and (GO_BUILD.match(body) or (path.endswith('go.mod') and body == '// indirect')):
        return True
    return body in NOTICES


def scan(files):
    problems, js = [], []
    for path, text in files:
        if exempt(path):
            continue
        if PurePosixPath(path).suffix.lower() in DOCUMENTS:
            problems.append((path, 0, 'prose document; delete it'))
            continue
        kind = language(path)
        if kind is None:
            problems.append((path, 0, 'no comment rule for this file type; add one to scripts/no_comments.py'))
            continue
        if kind == 'opaque':
            continue
        if text is None:
            problems.append((path, 0, 'not UTF-8 text'))
            continue
        try:
            if kind == 'json':
                json.loads(text)
                continue
            if kind == 'js':
                js.append((path, text, 0))
                continue
            if kind == 'html':
                page = Html()
                page.feed(text)
                page.close()
                found = page.comments
                js.extend((path, data, line - 1) for line, data in page.scripts)
                for line, data in page.styles:
                    found += spans_to_lines(data, css(data), line - 1)
            else:
                found = comments(path, text, kind)
        except json.JSONDecodeError as error:
            problems.append((path, error.lineno, f'not strict JSON (comments are not allowed): {error.msg}'))
            continue
        except LexError as error:
            problems.append((path, 0, f'cannot tokenize: {error}'))
            continue
        problems += [(path, line, comment_message(body)) for line, body in found if not allowed(path, kind, line, body)]
    for path, line, body in javascript(js):
        if not allowed(path, 'js', line, body):
            problems.append((path, line, comment_message(body)))
    return sorted(problems)


def comment_message(body):
    first = body.strip().splitlines()[0] if body.strip() else body
    return f'comment: {first[:100]}'


def tracked():
    out = subprocess.run(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'],
                         cwd=ROOT, capture_output=True, check=True).stdout
    return [p for p in out.decode().split('\0') if p and (ROOT / p).is_file()]


def read(path):
    if language(path) in (None, 'opaque') or exempt(path):
        return path, None
    try:
        return path, (ROOT / path).read_text(encoding='utf-8')
    except UnicodeDecodeError:
        return path, None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths', nargs='*', help='repository-relative files (default: every tracked or new file)')
    paths = parser.parse_args().paths or tracked()
    problems = scan([read(p) for p in paths])
    annotate = os.environ.get('GITHUB_ACTIONS') == 'true'
    for path, line, message in problems:
        print(f'{path}:{line}: {message}' if line else f'{path}: {message}')
        if annotate:
            print(f'::error file={path},line={max(line, 1)}::{message}')
    if problems:
        print(f'{len(problems)} problem(s) in {len({p for p, _, _ in problems})} file(s)', file=sys.stderr)
    sys.exit(1 if problems else 0)


if __name__ == '__main__':
    main()
