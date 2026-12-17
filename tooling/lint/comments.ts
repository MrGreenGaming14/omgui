import {posix} from 'node:path';
import {parser as python} from '@lezer/python';
import {Parser} from 'htmlparser2';
import ts from 'typescript';
import type {Problem} from './scan.ts';
import {shell, yaml} from './shell.ts';
import type {Comment} from './tokens.ts';
import {LexError, lineOf, tokens} from './tokens.ts';

const languages = {
  '.rs': 'rust', '.go': 'go', '.py': 'python', '.toml': 'toml', '.yml': 'yaml', '.yaml': 'yaml',
  '.sh': 'shell', '.bash': 'shell', '.css': 'css', '.html': 'html', '.json': 'json',
  '.webmanifest': 'json', '.txt': 'hash', '.ts': 'js', '.tsx': 'js', '.mts': 'js', '.cts': 'js',
  '.js': 'js', '.jsx': 'js', '.mjs': 'js', '.cjs': 'js', '.lean': 'lean', '.tla': 'tla',
} as const;
const notices = [
  '// Copyright (c) Meta Platforms, Inc. and affiliates.',
  '// Brand artwork: @lobehub/icons-static-svg 1.107.0 (MIT; see LICENSE-LobeHub).',
  '// Lucide glyphs (ISC).',
  '// Lucide glyph (ISC).',
];

export function rule(path: string) {
  const name = posix.basename(path), ext = posix.extname(path).toLowerCase();
  if (path.split('/').includes('fixtures') || ['Cargo.lock', 'package-lock.json', 'go.sum'].includes(name) ||
    path === 'crates/omgui-ci-features/Cargo.toml' || path === 'AGENTS.md' || path === 'README.md' ||
    path === 'SECURITY.md' || /^\.agents\/skills\/.+\.md$/.test(path)) return;
  if (path === '.github/CODEOWNERS') return 'hash';
  if (/^\.(?:md|mdx|markdown|rst|adoc|asciidoc)$/.test(ext)) return 'document';
  if (/^\.(?:png|webp|gif|jpe?g|ico|icns|svg|ttf|woff2?|pptx|webm|mp4|bin|db|jsonl)$/.test(ext)) return;
  if (name.startsWith('LICENSE') && (!ext || ext === '.txt')) return;
  if (name === 'go.mod') return 'go';
  if (/^formal\/[^/]+\.cfg$/.test(path)) return 'tla';
  if (name === '.gitignore' || name === '.gitattributes') return 'hash';
  return Object.hasOwn(languages, ext) ? languages[ext as keyof typeof languages] : 'unknown';
}

function javascript(file: ts.SourceFile, emit: Comment) {
  const ranges = new Map<number, number>();
  const jsx: ts.TextRange[] = [];
  function add(list?: ts.CommentRange[]) {
    if (list) for (const range of list) ranges.set(range.pos, range.end);
  }
  function visit(node: ts.Node) {
    if (ts.isJsxText(node)) {
      jsx.push(node);
      return;
    }
    if (node.kind >= ts.SyntaxKind.FirstJSDocNode && node.kind <= ts.SyntaxKind.LastJSDocNode) return;
    const children = node.getChildren(file);
    if (children.length) return children.forEach(visit);
    add(ts.getLeadingCommentRanges(file.text, node.pos));
    add(ts.getTrailingCommentRanges(file.text, node.end));
  }
  visit(file);
  for (const [pos, end] of ranges) {
    if (!jsx.some(node => pos >= node.pos && pos < node.end)) {
      emit(file.getLineAndCharacterOfPosition(pos).line + 1, file.text.slice(pos, end));
    }
  }
}

function html(text: string, emit: Comment) {
  let start = -1;
  const parser = new Parser({
    oncomment(body) {
      emit(lineOf(text, parser.startIndex), `<!--${body}-->`);
    },
    onopentag(name, attrs) {
      if (name === 'style' || (name === 'script' && (!attrs.type || ['module', 'text/javascript'].includes(attrs.type)))) {
        start = parser.endIndex + 1;
      }
    },
    onclosetag(name) {
      if (start < 0 || (name !== 'script' && name !== 'style')) return;
      const code = text.slice(start, parser.startIndex);
      const offset = lineOf(text, start) - 1;
      const nested: Comment = (line, body) => emit(offset + line, body);
      if (name === 'style') tokens(code, 'css', nested);
      else javascript(ts.createSourceFile('inline.js', code, ts.ScriptTarget.Latest), nested);
      start = -1;
    },
  }, {decodeEntities: false});
  parser.end(text);
}

type Language = (typeof languages)[keyof typeof languages];

export function comments(path: string, kind: Language, text: string, file: ts.SourceFile | undefined, problems: Problem[]) {
  const emit: Comment = (line, raw, end) => {
    const body = raw.trim();
    if (kind === 'lean' && end !== undefined && /^(?:\.github\/ci|formal)\/[^/]+\.lean$/.test(path) &&
        body.startsWith('/--') && /^\s*theorem\s/.test(text.slice(end))) return;
    if (line === 1 && body.startsWith('#!')) return;
    if (kind === 'go' && (/^\/\/go:build \S/.test(body) || (path.endsWith('go.mod') && body === '// indirect'))) return;
    if (!notices.includes(body)) problems.push([path, line, `comment: ${body.split(/[\r\n]/, 1)[0].slice(0, 100)}`]);
  };
  try {
    switch (kind) {
      case 'js':
        if (file) javascript(file, emit);
        break;
      case 'json': JSON.parse(text); break;
      case 'html': html(text, emit); break;
      case 'python':
        python.parse(text).iterate({enter(node) {
          if (node.name === 'Comment') emit(lineOf(text, node.from), text.slice(node.from, node.to));
          if (node.type.isError) throw new LexError(`invalid Python on line ${lineOf(text, node.from)}`);
        }});
        break;
      case 'hash':
        text.split('\n').forEach((line, index) => { if (line.trimStart().startsWith('#')) emit(index + 1, line); });
        break;
      case 'yaml': yaml(text, emit); break;
      case 'shell': shell(text, emit); break;
      default: tokens(text, kind, emit);
    }
  } catch (error) {
    if (error instanceof LexError) problems.push([path, 0, `cannot tokenize: ${error.message}`]);
    else if (kind === 'json' && error instanceof SyntaxError) {
      const line = Number(/\bline (\d+)/.exec(error.message)?.[1] ?? 1);
      problems.push([path, line, `not strict JSON (comments are not allowed): ${error.message}`]);
    } else throw error;
  }
}
