use std::path::PathBuf;

use tokio::process::Command;

type Selection = Result<Option<PathBuf>, String>;

enum Picker<'a> { Folder, Open(&'a str), Save(&'a str) }

pub(crate) async fn pick_folder(start: PathBuf) -> Selection { pick(start, Picker::Folder).await }
pub(crate) async fn open_file(start: PathBuf, pattern: &str) -> Selection { pick(start, Picker::Open(pattern)).await }
pub(crate) async fn save_file(start: PathBuf, name: &str) -> Selection { pick(start, Picker::Save(name)).await }

#[cfg(windows)]
async fn pick(start: PathBuf, picker: Picker<'_>) -> Selection {
    use omgui_util::exec::NoWindow;
    const SCRIPT: &str = "$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
switch ($env:OMGUI_DIALOG_KIND) {
    'folder' {
        $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
        $dialog.Description = 'Choose a folder'
        $dialog.SelectedPath = $env:OMGUI_DIALOG_START
    }
    'open' {
        $dialog = New-Object System.Windows.Forms.OpenFileDialog
        $dialog.Filter = 'Files|' + $env:OMGUI_DIALOG_DATA
    }
    'save' {
        $dialog = New-Object System.Windows.Forms.SaveFileDialog
        $dialog.FileName = $env:OMGUI_DIALOG_DATA
        $dialog.DefaultExt = [IO.Path]::GetExtension($dialog.FileName).TrimStart('.')
        $dialog.OverwritePrompt = $true
    }
}
if ($env:OMGUI_DIALOG_KIND -ne 'folder') { $dialog.InitialDirectory = $env:OMGUI_DIALOG_START }
$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
try {
    if ($dialog.ShowDialog($owner) -eq 'OK') {
        if ($env:OMGUI_DIALOG_KIND -eq 'folder') { [Console]::Out.Write($dialog.SelectedPath) }
        else { [Console]::Out.Write($dialog.FileName) }
    }
} finally { $dialog.Dispose(); $owner.Dispose() }";
    let (kind, data) = match picker { Picker::Folder => ("folder", ""), Picker::Open(pattern) => ("open", pattern), Picker::Save(name) => ("save", name) };
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", SCRIPT])
        .env("OMGUI_DIALOG_KIND", kind).env("OMGUI_DIALOG_START", start).env("OMGUI_DIALOG_DATA", data)
        .no_window().output().await.map_err(|error| format!("The file dialog failed: {error}"))?;
    if !output.status.success() { return Err(dialog_error("PowerShell", &output)); }
    let path = String::from_utf8(output.stdout).map_err(|error| format!("The file dialog returned an invalid path: {error}"))?;
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

#[cfg(unix)]
const ZENITY_CANCEL: i32 = 42;

#[cfg(unix)]
fn commands(start: PathBuf, picker: Picker<'_>) -> [(&'static str, Command); 2] {
    let mut zenity = Command::new("zenity");
    let mut kdialog = Command::new("kdialog");
    let cancel = ZENITY_CANCEL.to_string();
    zenity.arg("--file-selection").env("ZENITY_CANCEL", &cancel).env("ZENITY_ESC", &cancel);
    match picker {
        Picker::Folder => {
            zenity.args(["--directory", "--title=Choose a folder"]);
            kdialog.arg("--getexistingdirectory").arg(&start).args(["--title", "Choose a folder"]);
            zenity.arg("--filename").arg(start.join(""));
        }
        Picker::Open(pattern) => {
            let mut unselected = start.join(".omgui-picker-start");
            while unselected.exists() { unselected.as_mut_os_string().push("_"); }
            zenity.arg(format!("--file-filter={pattern}")).arg("--filename").arg(unselected);
            kdialog.arg("--getopenfilename").arg(start).arg(pattern);
        }
        Picker::Save(name) => {
            let path = start.join(name);
            zenity.args(["--save", "--confirm-overwrite", "--filename"]).arg(&path);
            kdialog.arg("--getsavefilename").arg(path);
        }
    }
    [("zenity", zenity), ("kdialog", kdialog)]
}

#[cfg(unix)]
async fn pick(start: PathBuf, picker: Picker<'_>) -> Selection {
    use omgui_util::workload::{Owner, track_tokio};

    for (program, mut command) in commands(start, picker) {
        track_tokio(&mut command, Owner::Job("File picker".into())).map_err(|error| format!("The {program} dialog failed: {error}"))?;
        match command.output().await {
            Ok(output) => return selection(program, output),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("The {program} dialog failed: {error}")),
        }
    }
    Err("No file dialog found: install zenity or kdialog".to_owned())
}

#[cfg(unix)]
fn selection(program: &str, mut output: std::process::Output) -> Selection {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    if output.status.success() {
        // Strip the dialog's record terminator, not whitespace in the path itself.
        if output.stdout.last() == Some(&b'\n') { output.stdout.pop(); }
        return Ok((!output.stdout.is_empty()).then(|| PathBuf::from(OsString::from_vec(output.stdout))));
    }
    let code = output.status.code();
    if (program == "zenity" && code == Some(ZENITY_CANCEL)) || (program == "kdialog" && code == Some(1) && output.stderr.is_empty()) { return Ok(None); }
    Err(dialog_error(program, &output))
}

fn dialog_error(program: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() { format!("The {program} dialog failed ({})", output.status) }
    else { format!("The {program} dialog failed: {detail}") }
}

#[cfg(all(test, unix))]
mod tests {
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
}
