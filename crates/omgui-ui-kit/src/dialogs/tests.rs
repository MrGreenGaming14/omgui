use super::*;
use std::ffi::OsStr;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Output};

#[test]
fn open_starts_inside_workspace_without_selecting_an_existing_file() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join(".omgui-picker-start"), b"existing user file").unwrap();
    let [(_, zenity), (_, kdialog)] = commands(workspace.path().to_owned(), Picker::Open("*"));
    let args: Vec<_> = zenity.as_std().get_args().collect();
    assert_eq!(args[..3], ["--file-selection", "--file-filter=*", "--filename"].map(OsStr::new));
    let target = std::path::Path::new(args[3]);
    assert_eq!(target.parent(), Some(workspace.path()));
    assert!(!target.exists());
    assert_eq!(kdialog.as_std().get_args().collect::<Vec<_>>(), [OsStr::new("--getopenfilename"), workspace.path().as_os_str(), OsStr::new("*")]);
}

#[test]
fn cancellation_and_startup_errors_have_distinct_results() {
    let [(_, zenity), _] = commands(PathBuf::from("/"), Picker::Open("*"));
    let env: std::collections::BTreeMap<_, _> = zenity.as_std().get_envs().collect();
    let output = |code: i32, stderr: &[u8]| Output { status: ExitStatus::from_raw(code << 8), stdout: Vec::new(), stderr: stderr.to_vec() };
    for key in ["ZENITY_CANCEL", "ZENITY_ESC"] {
        let code = env[OsStr::new(key)].unwrap().to_str().unwrap().parse().unwrap();
        assert_eq!(selection("zenity", output(code, b"GtkDialog mapped without a transient parent. This is discouraged.")).unwrap(), None);
    }
    for program in ["zenity", "kdialog"] {
        assert!(selection(program, output(1, b"could not open display")).unwrap_err().contains("could not open display"));
    }
    assert_eq!(selection("kdialog", output(1, b"")).unwrap(), None);
}
