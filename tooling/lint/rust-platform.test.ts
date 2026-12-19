import assert from 'node:assert/strict';
import {test} from 'node:test';
import {scan} from './scan.ts';

function lines(text: string, path = 'crates/demo/src/lib.rs') {
  return scan([path], () => text, {root: '.', comments: true, rustPlatform: true}).problems
    .filter(([, , message]) => !message.startsWith('comment:')).map(([file, line]) => {
      assert.equal(file, path);
      return line;
    });
}

test('Rust platform predicates report each offending line', () => {
  assert.deepEqual(lines(`#![cfg(any(unix,
    not(windows)))]
    #[cfg_attr(all(feature = "io", target_os = "linux"), derive(Debug))]
    #[cfg_attr(feature = "io", cfg(target_family = "unix"))]
    fn active() -> bool { cfg! (any(target_vendor = "apple",
      target_env = "gnu")) }`), [1, 2, 3, 4, 5, 6]);
});

test('Rust platform APIs include grouped imports and qualified paths', () => {
  assert.deepEqual(lines(`use std::os::{unix::fs::PermissionsExt,
    windows::io::AsRawHandle};
    use std::{io, os::{linux, macos}};
    use windows_sys::Win32;
    use ::windows::core;
    use nix as sys;
    unsafe { libc /* gap */ :: getpid() };
    std::os::unix::fs::symlink(a, b);`), [1, 2, 3, 3, 4, 5, 6, 7, 8]);
});

test('Rust platform homes accept OS code without exempting lookalike paths', () => {
  const source = '#[cfg(unix)] use libc::getpid;';
  for (const path of ['src/platform.rs', 'src/platform/mod.rs', 'src/platform/windows.rs', 'src/fs/dir_macos.rs',
    'src/fs_linux.rs', 'src/exec_unix.rs', 'src/io_windows.rs']) {
    assert.deepEqual(lines(source, `crates/demo/${path}`), [], path);
  }
  for (const path of ['src/platforms/mod.rs', 'src/io/platform.rs', 'src/windows.rs', 'fixtures/os.rs']) {
    assert.deepEqual(lines(source, path), [1, 1], path);
  }
});

test('Rust build scripts, test files and inline test modules are exempt', () => {
  for (const path of ['build.rs', 'tests/api.rs', 'src/tests/nested/mod.rs', 'src/tests.rs', 'src/io_tests.rs']) {
    assert.deepEqual(lines('cfg!(windows)', `crates/demo/${path}`), [], path);
  }
  assert.deepEqual(lines(`#[cfg(test)] #[path = "tests.rs"] pub(crate) mod cases {
    fn helper() { if cfg!(windows) { let _ = '}'; } }
    mod nested { use libc::getpid; }
  }
  #[cfg(test)] mod external;
  mod production { use nix::unistd; }
  #[cfg(not(test))] mod other { #[cfg(unix)] fn run() {} }`), [6, 7]);
});

test('Rust strings, comments and portable names are not platform code', () => {
  assert.deepEqual(lines(`// cfg!(unix)
    /* std::os::linux /* windows_sys::Win32 */ */
    const TEXT: &str = r##"#[cfg(windows)] "libc::getpid""##;
    #[cfg(feature = "windows")] #[cfg_attr(debug_assertions, derive(Debug), allow(unix))]
    fn args() { run(x, cfg(windows)); }
    fn windows() { let _ = "nix::unistd"; data.windows(2); }
    use std::os::raw::c_int;
    use crate::windows::Window;`), []);
});
