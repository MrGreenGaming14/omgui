use super::*;

fn touch_exe(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if cfg!(windows) {
        std::fs::write(path, "").unwrap();
    } else {
        omgui_util::exec::write_executable(path, "#!/bin/sh\n").unwrap();
    }
}

#[test]
fn discovery_ranks_path_over_playwright_and_newest_first() {
    let tmp = tempfile::tempdir().unwrap();
    let (bin, home) = (tmp.path().join("bin"), tmp.path().join("home"));
    let cache = home.join(".cache/ms-playwright");
    let shell = cache.join("chromium_headless_shell-1300").join(PLAYWRIGHT[1][0]);
    let revisions = ["chromium-1200", "chromium-900"].map(|dir| cache.join(dir).join(PLAYWRIGHT[0][0]));
    revisions.iter().chain([&shell]).for_each(|exe| touch_exe(exe));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("chrome"), "not executable").unwrap();
    let ours = |headed| {
        let found = chrome_candidates(Some(bin.as_os_str()), Some(&home), headed);
        found.into_iter().filter(|p| p.starts_with(tmp.path())).collect::<Vec<_>>()
    };
    assert_eq!(ours(false), [&revisions[..], std::slice::from_ref(&shell)].concat());
    assert!(!ours(true).contains(&shell), "headed discovery skips the headless shell");
    let on_path = bin.join(if cfg!(windows) { "chromium.exe" } else { "chromium" });
    touch_exe(&on_path);
    assert_eq!(find_chrome(Some(bin.as_os_str()), Some(&home), false), Some(on_path));
    // The virtual-display capture path depends on X11 and Xvfb.
    #[cfg(target_os = "linux")]
    {
        assert_eq!(find_xvfb(Some(bin.as_os_str())), None);
        touch_exe(&bin.join("Xvfb"));
        assert_eq!(find_xvfb(Some(bin.as_os_str())), Some(bin.join("Xvfb")));
    }
}
