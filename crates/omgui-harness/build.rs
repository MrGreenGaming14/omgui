use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_TESTING").is_none() { return; }

    // These std-only helpers also serve tests in dependent crates, where Cargo
    // doesn't provide this package's CARGO_BIN_EXE_* variables.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let suffix = if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" { ".exe" } else { "" };
    for (name, source) in [("OMGUI_FAKE_HARNESS", "fixtures/fake-harness.rs"), ("OMGUI_FAKE_CLAUDE", "fixtures/claude/fake-cli.rs")] {
        println!("cargo::rerun-if-changed={source}");
        let exe = out.join(format!("{name}{suffix}"));
        let mut rustc = Command::new(env::var_os("RUSTC").unwrap());
        rustc.args(["--edition=2024", "--target", &target, source, "-o"]).arg(&exe);
        if let Some(linker) = env::var_os("RUSTC_LINKER") {
            let mut option = std::ffi::OsString::from("linker=");
            option.push(linker);
            rustc.arg("-C").arg(option);
        }
        assert!(rustc.status().unwrap().success(), "failed to build {source}");
        println!("cargo::rustc-env={name}={}", exe.display());
    }
}
