use tokio::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub fn job_tree(cmd: &mut process_wrap::tokio::CommandWrap) { tree(cmd.wrap(process_wrap::tokio::KillOnDrop)) }

pub fn tree(cmd: &mut process_wrap::tokio::CommandWrap) {
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject).wrap(process_wrap::tokio::CreationFlags(windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW)));
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
}

pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, CREATE_NO_WINDOW);
        self
    }
}
