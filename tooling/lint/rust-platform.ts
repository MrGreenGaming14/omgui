import {rustPlatformPath} from '../verification/platform-sensitive.ts';
import type {Problem} from './scan.ts';
import {lineOf} from './tokens.ts';

const predicate = /^(?:windows|unix|target_os|target_family|target_vendor|target_env)$/;
const os = /^(?:windows|unix|linux|macos)$/;
const api = /^(?:windows_sys|windows|libc|nix)$/;

export function checkRustPath(path: string) {
  return path.endsWith('.rs') && !rustPlatformPath(path) && !/(?:^|\/)(?:tests\/|(?:build|tests|[^/]+_tests)\.rs$)/.test(path);
}

export function rustPlatformRule(path: string, text: string, problems: Problem[]) {
  if (!/\b(?:windows_sys|windows|unix|linux|macos|target_os|target_family|target_vendor|target_env|libc|nix)\b/.test(text)) return;
  const words: string[] = [], offsets: number[] = [];
  function code(value: string, offset: number) {
    words.push(value);
    offsets.push(offset);
  }
  function report(i: number) {
    problems.push([path, lineOf(text, offsets[i]), `move platform-specific ${words[i]} to a Rust platform module`]);
  }
  function end(start: number, close: string) {
    let depth = 1;
    for (let i = start + 1; i < words.length; i++) {
      if (words[i] === words[start]) depth++;
      if (words[i] === close && !--depth) return i;
    }
    return words.length;
  }
  function testBody(i: number) {
    while (words[i] === '#' && words[i + 1] === '[') i = end(i + 1, ']') + 1;
    if (words[i] === 'pub') {
      i++;
      if (words[i] === '(') i = end(i, ')') + 1;
    }
    if (words[i] === 'mod' && words[i + 2] === '{') return end(i + 2, '}');
  }
  function checkPredicate(open: number, last: number, conditional: boolean) {
    let depth = 0;
    for (let j = open + 1; j < last; j++) {
      if (conditional && !depth && words[j] === ',') {
        for (let k = j + 1; k < last; k++) {
          if (words[k + 1] !== '(') continue;
          const close = end(k + 1, ')');
          if (words[k] === 'cfg' || words[k] === 'cfg_attr') checkPredicate(k + 1, close, words[k] === 'cfg_attr');
          k = close;
        }
        return;
      }
      if (words[j] === '(') depth++;
      if (words[j] === ')') depth--;
      if (predicate.test(words[j])) report(j);
    }
  }
  function check() {
    const groups: string[] = [];
    let prefix = '', importing = false;
    for (let i = 0; i < words.length; i++) {
      const word = words[i];
      const attribute = words[i - 1] === '[' && (words[i - 2] === '#' || (words[i - 2] === '!' && words[i - 3] === '#')) &&
        (word === 'cfg' || word === 'cfg_attr');
      const open = attribute ? i + 1 : i + 2;
      if ((attribute || (word === 'cfg' && words[i + 1] === '!')) && words[open] === '(') {
        const last = end(open, ')');
        if (attribute && word === 'cfg' && words[i + 2] === 'test' && last === i + 3 && words[last + 1] === ']') {
          const body = testBody(last + 2);
          if (body !== undefined) {
            i = body;
            continue;
          }
        }
        checkPredicate(open, last, word === 'cfg_attr');
      }
      if (word === 'use') importing = true;
      if (word === ';') importing = false;
      if (importing && word === '{') groups.push(prefix);
      if (importing && word === '}') groups.pop();
      if (word === ':') continue;
      const next = words[i + 1] === ':' && words[i + 2] === ':';
      if (prefix === 'std::os::' && os.test(word)) report(i);
      if (!prefix && api.test(word) && (next || importing || words[i - 1] === 'crate') && words[i - 1] !== 'as') report(i);
      prefix = next && /^\w+$/.test(word) && word !== 'use' ? prefix + word + '::' : groups.at(-1) ?? '';
    }
  }
  return {code, check};
}
