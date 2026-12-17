import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, readSync, readdirSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import type pins from '../toolchains.json';

export type Key = keyof typeof pins.linuxX64Sha256;
export type Versions = typeof pins & {go: string};

export function readPins(root: string): Versions {
  const data: typeof pins = JSON.parse(readFileSync(join(root, 'tooling/toolchains.json'), 'utf8'));
  const mod = readFileSync(join(root, data.goMod), 'utf8');
  const go = /^toolchain\s+go(\S+)/m.exec(mod)?.[1] ?? /^go\s+(\S+)/m.exec(mod)?.[1];
  if (!go) throw new Error(`Missing Go version in ${data.goMod}`);
  const versions = {...data, go};
  for (const url of [data.leanUrl, data.ubuntuSnapshot]) {
    if (!/^https:\/\/[^\s/]+\/\S+$/.test(url)) throw new Error(`Expected HTTPS download URL: ${url}`);
  }
  for (const key of Object.keys(archives) as Key[]) {
    const exact = archives[key].deb ? /^[\d][\w.+:~-]+$/ : key === 'java' ? /^\d+\.\d+\.\d+\+\d+$/ : /^\d+\.\d+\.\d+$/;
    if (typeof versions[key] !== 'string' || !exact.test(versions[key]) || !/^[a-f0-9]{64}$/.test(data.linuxX64Sha256[key])) {
      throw new Error(`Invalid pin for ${key}`);
    }
  }
  return versions;
}

type Archive = {binary: string; url?: string; deb?: string; flat?: boolean; strip?: boolean; file?: true; args?: string[]};
const node = {binary: 'node', url: 'https://nodejs.org/dist/v{version}/node-v{version}-linux-x64.tar.xz'};
const github = 'https://github.com';
export const archives: Record<Key, Archive> = {
  nodeCI: node,
  nodeRelease: node,
  rust: {binary: 'rustc', url: 'https://static.rust-lang.org/dist/rust-{version}-x86_64-unknown-linux-gnu.tar.xz'},
  go: {binary: 'go', url: 'https://dl.google.com/go/go{version}.linux-amd64.tar.gz', args: ['version']},
  lean: {binary: 'lean'},
  java: {binary: 'java', args: ['-version'],
    url: `${github}/adoptium/temurin21-binaries/releases/download/jdk-{version}/OpenJDK21U-jre_x64_linux_hotspot_{build}.tar.gz`},
  tla: {binary: 'tla2tools.jar', file: true, url: `${github}/tlaplus/tlaplus/releases/download/v{version}/tla2tools.jar`},
  nextest: {binary: 'cargo-nextest', flat: true, args: ['nextest', '--version'],
    url: `${github}/nextest-rs/nextest/releases/download/cargo-nextest-{version}/cargo-nextest-{version}-x86_64-unknown-linux-gnu.tar.gz`},
  machete: {binary: 'cargo-machete', flat: true, strip: true, args: ['machete', '--version'],
    url: `${github}/bnjbvr/cargo-machete/releases/download/v{version}/cargo-machete-v{version}-x86_64-unknown-linux-musl.tar.gz`},
  mutants: {binary: 'cargo-mutants', flat: true, args: ['mutants', '--version'],
    url: `${github}/sourcefrog/cargo-mutants/releases/download/v{version}/cargo-mutants-x86_64-unknown-linux-gnu.tar.gz`},
  actionlint: {binary: 'actionlint', flat: true, args: ['-version'],
    url: `${github}/rhysd/actionlint/releases/download/v{version}/actionlint_{version}_linux_amd64.tar.gz`},
  golangciLint: {binary: 'golangci-lint', flat: true, strip: true,
    url: `${github}/golangci/golangci-lint/releases/download/v{version}/golangci-lint-{version}-linux-amd64.tar.gz`},
  sccache: {binary: 'sccache', flat: true, strip: true,
    url: `${github}/mozilla/sccache/releases/download/v{version}/sccache-v{version}-x86_64-unknown-linux-musl.tar.gz`},
  shellcheck: {binary: 'shellcheck', flat: true, strip: true,
    url: `${github}/koalaman/shellcheck/releases/download/v{version}/shellcheck-v{version}.linux.x86_64.tar.gz`},
  pyflakes: {binary: 'pyflakes', url: 'https://files.pythonhosted.org/packages/source/p/pyflakes/pyflakes-{version}.tar.gz'},
  xvfb: {binary: 'xvfb-run', deb: 'universe/x/xorg-server'},
  xauth: {binary: 'xauth', deb: 'main/x/xauth'},
  strace: {binary: 'strace', deb: 'main/s/strace'},
};

function download(url: string, file: string) {
  const args = ['--fail', '--silent', '--show-error', '--location', '--proto', '=https', '--output', file, url];
  const result = spawnSync('curl', args, {encoding: 'utf8'});
  if (result.error) throw result.error;
  if (result.status === 18 || result.status === 56) {
    execFileSync('curl', args);
  } else if (result.status !== 0) {
    throw new Error(`Download failed for ${url}: ${result.stderr.trim() || result.signal}`);
  }
}

export function sha256(path: string) {
  const hash = createHash('sha256');
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  const fd = openSync(path, 'r');
  try {
    let n;
    while ((n = readSync(fd, buffer)) > 0) hash.update(buffer.subarray(0, n));
  } finally {
    closeSync(fd);
  }
  return hash.digest('hex');
}

function verify(path: string, expected: string) {
  if (sha256(path) !== expected) throw new Error(`SHA256 mismatch for ${path}`);
}

function aptDownload(pkg: string, cwd: string) {
  const apt = spawnSync('apt-get', ['download', pkg], {cwd, encoding: 'utf8'});
  if (apt.error) throw apt.error;
  if (apt.status === 0) return readdirSync(cwd).find(name => name.endsWith('.deb'));
}

function flock(lock: number) {
  execFileSync('flock', ['-x', '3'], {stdio: ['ignore', 'ignore', 'pipe', lock]});
}

type Installer = {
  platform: NodeJS.Platform;
  arch: string;
  fetcher?: typeof download;
  apt?: typeof aptDownload;
  acquire?: typeof flock;
};

export function install(key: Key, versions: Versions, target: string, ready: () => boolean,
  {platform, arch, fetcher = download, apt = aptDownload, acquire = flock}: Installer = process) {
  if (platform !== 'linux' || arch !== 'x64') throw new Error('Automatic downloads require Linux x64');
  const {deb, flat, strip, url} = archives[key];
  mkdirSync(dirname(target), {recursive: true});
  const stage = mkdtempSync(`${target}.`);
  const prefix = join(stage, 'prefix');
  const digest = versions.linuxX64Sha256[key];
  try {
    mkdirSync(prefix);
    if (deb) {
      const name = apt(`${key}=${versions[key]}`, stage);
      const file = join(stage, name ?? 'archive.deb');
      if (!name) {
        const version = versions[key].split(':').at(-1);
        fetcher(`${versions.ubuntuSnapshot}${deb}/${key}_${version}_amd64.deb`, file);
      }
      verify(file, digest);
      execFileSync('dpkg-deb', ['-x', file, prefix]);
    } else {
      const file = join(stage, 'archive');
      const version = versions[key];
      fetcher((url ?? versions.leanUrl).replaceAll('{version}', encodeURIComponent(version)).replace('{build}', version.replace('+', '_')), file);
      verify(file, digest);
      if (archives[key].file) {
        renameSync(file, join(prefix, archives[key].binary));
      } else {
        const directory = key === 'rust' || key === 'pyflakes' ? join(stage, key) : flat ? join(prefix, 'bin') : prefix;
        mkdirSync(directory, {recursive: true});
        execFileSync('tar', ['-xf', file, '-C', directory, ...(!flat || strip ? ['--strip-components=1'] : [])]);
        if (key === 'pyflakes') {
          mkdirSync(join(prefix, 'bin'));
          execFileSync('python3', ['-m', 'zipapp', directory, '-m', 'pyflakes.api:main', '-p', '/usr/bin/python3', '-o', join(prefix, 'bin/pyflakes')]);
        }
        if (key === 'rust') execFileSync(join(directory, 'install.sh'), [`--prefix=${prefix}`, '--disable-ldconfig',
          '--components=rustc,rust-std-x86_64-unknown-linux-gnu,cargo,clippy-preview,rustfmt-preview']);
      }
    }
    if (!archives[key].file) writeFileSync(join(prefix, '.sha256'), digest);
    const lock = openSync(`${target}.lock`, 'a');
    try {
      acquire(lock);
      if (existsSync(target)) {
        if (ready()) return;
        renameSync(target, join(stage, 'previous'));
      }
      renameSync(prefix, target);
    } finally {
      closeSync(lock);
    }
  } finally {
    rmSync(stage, {recursive: true, force: true});
  }
}
