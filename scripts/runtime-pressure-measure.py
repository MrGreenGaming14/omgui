"""Bounded offline rust-analyzer comparison. See docs/contributing.md for the unit sandbox."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time


def emit(**fields):
    print(json.dumps(fields), flush=True)


def prepare_unit():
    if sys.platform != 'linux':
        sys.exit('Requires Linux cgroup v2')
    entry = Path('/proc/self/cgroup').read_text().strip()
    relative = Path(entry.removeprefix('0::/'))
    if not entry.startswith('0::/') or relative.is_absolute() or '..' in relative.parts or relative.name != 'omgui-pressure-measure.service':
        sys.exit('Use the dedicated transient service in docs/contributing.md')
    unit = Path('/sys/fs/cgroup') / relative
    if (unit / 'cgroup.procs').read_text().split() != [str(os.getpid())]:
        sys.exit('Expected a dedicated empty service')
    for name, cap in [('memory.max', 384 * 1024**2), ('memory.swap.max', 32 * 1024**2), ('pids.max', 96)]:
        value = (unit / name).read_text().strip()
        if not value.isdecimal() or int(value) > cap:
            sys.exit(f'Missing sandbox limit: {name}')
    # A domain controller can only be enabled at an unpopulated internal node.
    monitor = unit / 'monitor'
    monitor.mkdir()
    (monitor / 'cgroup.procs').write_text('0')
    (unit / 'cgroup.subtree_control').write_text('+memory +pids')
    return unit


def memory(group):
    fields = {}
    for name in ('current', 'high', 'max', 'swap.current', 'swap.max'):
        value = (group / f'memory.{name}').read_text().strip()
        fields[name] = int(value) if value != 'max' else value
    fields['events'] = {k: int(v) for k, v in (line.split() for line in (group / 'memory.events').read_text().splitlines())}
    fields['psi_avg10_pct'] = {}
    for line in (group / 'memory.pressure').read_text().splitlines():
        scope, avg10, *_ = line.split()
        fields['psi_avg10_pct'][scope] = float(avg10.removeprefix('avg10='))
    return fields


def descendants(leaf, root_pid):
    rows = []
    for pid in (leaf / 'cgroup.procs').read_text().split():
        try:
            status = dict(line.split(':', 1) for line in Path(f'/proc/{pid}/status').read_text().splitlines())
        except (FileNotFoundError, ProcessLookupError):
            continue  # A short-lived Cargo/rustc helper exited mid-sample.
        name = status['Name'].strip()
        rows.append(dict(role='analyzer' if int(pid) == root_pid else 'descendant',
                         direct_child=int(status['PPid']) == root_pid,
                         tool=name if name in ('rust-analyzer', 'cargo', 'rustc') else 'other',
                         rss_kib=int(status['VmRSS'].split()[0]) if 'VmRSS' in status else None))
    return rows


def fixture(root):
    (root / 'src').mkdir(parents=True)
    (root / 'Cargo.toml').write_text('[package]\nname="fixture"\nversion="0.1.0"\nedition="2021"\n')
    (root / 'src/lib.rs').write_text(''.join(f'pub fn item_{i}() -> usize {{ {i} }}\n' for i in range(128)))


async def call(proc, method, params, request_id=None):
    message = dict(jsonrpc='2.0', method=method, params=params)
    if request_id is not None:
        message['id'] = request_id
    data = json.dumps(message).encode()
    proc.stdin.write(f'Content-Length: {len(data)}\r\n\r\n'.encode() + data)
    await proc.stdin.drain()
    if request_id is None:
        return
    while True:
        header = await proc.stdout.readuntil(b'\r\n\r\n')
        size = next(int(line.split(b':')[1]) for line in header.lower().splitlines() if line.startswith(b'content-length:'))
        reply = json.loads(await proc.stdout.readexactly(size))
        if reply.get('id') == request_id and 'method' not in reply:
            if 'error' in reply:
                raise RuntimeError(f'{method} failed: {reply["error"]["code"]}')
            return reply['result']


async def connect(proc, root):
    options = {'cargo': {'sysroot': None, 'buildScripts': {'enable': False}},
               'procMacro': {'enable': False}, 'checkOnSave': False, 'numThreads': 2}
    await call(proc, 'initialize', dict(processId=os.getpid(), rootUri=root.as_uri(),
                                       capabilities={}, initializationOptions=options), 1)
    await call(proc, 'initialized', {})
    source = root / 'src/lib.rs'
    document = dict(uri=source.as_uri(), languageId='rust', version=1, text=source.read_text())
    await call(proc, 'textDocument/didOpen', dict(textDocument=document))
    symbols = await call(proc, 'textDocument/documentSymbol', dict(textDocument=dict(uri=source.as_uri())), 2)
    if not symbols or not any(symbol['name'] == 'item_127' for symbol in symbols):
        raise RuntimeError('Missing fixture symbol')


async def disconnect(proc):
    await call(proc, 'shutdown', None, 3)
    await call(proc, 'exit', None)
    if await proc.wait() != 0:
        raise RuntimeError('Unexpected analyzer exit')


async def measure(unit, mode, home, analyzer):
    roots = [home / 'one', home / ('one' if mode == 'same' else 'two')]
    for root in set(roots):
        fixture(root)
    env = dict(HOME=str(home), PATH=os.environ['PATH'], CARGO_NET_OFFLINE='true',
               CARGO_BUILD_JOBS='1', RAYON_NUM_THREADS='2', TMPDIR=str(home))
    leaves = {}
    children = {}
    started = time.monotonic()

    def sample(phase):
        groups = {key: dict(**memory(leaf), processes=descendants(leaf, children[key].pid), exit=children[key].returncode)
                  for key, leaf in leaves.items()}
        emit(mode=mode, phase=phase, elapsed_ms=round((time.monotonic() - started) * 1000),
             aggregate=memory(unit), leaves=groups)

    async def start(key, root):
        leaf = unit / key
        leaf.mkdir()
        # Enroll before exec so all analyzer helpers inherit the same leaf.
        diagnostics = home / f'{key}.stderr'
        with diagnostics.open('wb') as stderr:
            proc = await asyncio.create_subprocess_exec(
                '/bin/sh', '-ec', 'echo 0 > "$1/cgroup.procs"; exec "$2"', 'sh', str(leaf), analyzer,
                cwd=root, env=env, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
                stderr=stderr)
        leaves[key], children[key] = leaf, proc
        try:
            await connect(proc, root)
        except (asyncio.IncompleteReadError, BrokenPipeError) as error:
            await proc.wait()
            with diagnostics.open('rb') as stderr:
                details = stderr.read(2048).decode(errors='replace').replace(str(home), '<fixture>')
            raise RuntimeError(f'Analyzer {key} exited {proc.returncode}: {details.strip()}') from error
        emit(mode=mode, phase='symbols_verified', leaf=key)

    async def observe():
        while True:
            sample('sampling')
            await asyncio.sleep(0.5)

    sample('baseline')
    observer = asyncio.create_task(observe())
    try:
        await asyncio.gather(start('a', roots[0]), start('b', roots[1]))
        await asyncio.sleep(2)
        sample('both_connected')
        await disconnect(children['b'])
        sample('b_disconnected')
        await start('b2', roots[1])
        await asyncio.sleep(2)
        sample('b_reconnected')
        await asyncio.gather(disconnect(children['a']), disconnect(children['b2']))
        sample('complete')
    finally:
        observer.cancel()
        await asyncio.gather(observer, return_exceptions=True)
        for key, proc in children.items():
            if proc.returncode is None:
                emit(mode=mode, phase='requested_cleanup', leaf=key)
                (leaves[key] / 'cgroup.kill').write_text('1')
                await proc.wait()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['same', 'distinct'])
    args = parser.parse_args()
    analyzer = shutil.which('rust-analyzer')
    if not analyzer:
        sys.exit('Install rust-analyzer before running this comparison')
    unit = prepare_unit()
    with tempfile.TemporaryDirectory(dir='/tmp') as directory:
        asyncio.run(asyncio.wait_for(measure(unit, args.mode, Path(directory), analyzer), timeout=25))
