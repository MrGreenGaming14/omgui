//! Windows enrollment must survive until CreateProcess returns a suspended child.
use super::{Owner, io};
use std::process;
#[cfg(windows)]
use std::process::Stdio;
use tokio::process::{Child, Command};
use process_wrap::tokio::CommandWrap;

#[derive(Default)]
pub(super) struct Launch {
    #[cfg(windows)]
    group: Option<super::Enrollment>,
}

pub(super) fn prepare(command: &mut process::Command, owner: Owner, analyzer: bool) -> io::Result<Launch> {
    #[cfg(windows)]
    {
        let _ = command;
        Ok(Launch { group: super::platform::reserve(owner, analyzer)? })
    }
    #[cfg(not(windows))]
    {
        let _ = analyzer;
        if let Some(group) = super::enroll(owner)? { group.attach(command)?; }
        Ok(Launch::default())
    }
}

#[must_use]
pub struct Tracked {
    pub(super) command: Command,
    pub(super) launch: Launch,
}

impl From<Command> for Tracked {
    fn from(command: Command) -> Self { Self { command, launch: Launch::default() } }
}

pub fn track_tokio(mut command: Command, owner: Owner) -> io::Result<Tracked> {
    let launch = prepare(command.as_std_mut(), owner, false)?;
    Ok(Tracked { command, launch })
}

impl Tracked {
    pub fn command_mut(&mut self) -> &mut Command { &mut self.command }

    pub fn wrapped(self) -> CommandWrap {
        let mut command = CommandWrap::from(self.command);
        #[cfg(windows)]
        if let Some(group) = self.launch.group { command.wrap(group); }
        #[cfg(not(windows))]
        let _ = (&mut command, self.launch);
        command
    }

    pub fn spawn(&mut self) -> io::Result<Child> {
        #[cfg(windows)]
        if let Some(group) = &self.launch.group {
            self.command.creation_flags(super::platform::SUSPENDED);
            let mut child = self.command.spawn()?;
            if let Err(error) = group.start(&child, true) {
                let _ = child.start_kill();
                return Err(error);
            }
            return Ok(child);
        }
        self.command.spawn()
    }
}

#[must_use]
pub struct SyncLaunch<'a> {
    command: &'a mut process::Command,
    #[cfg(windows)]
    launch: Launch,
}

pub fn track(command: &mut process::Command, owner: Owner) -> io::Result<SyncLaunch<'_>> {
    let launch = prepare(command, owner, false)?;
    #[cfg(not(windows))]
    let _ = launch;
    Ok(SyncLaunch { command, #[cfg(windows)] launch })
}

impl SyncLaunch<'_> {
    pub fn spawn(self) -> io::Result<process::Child> {
        #[cfg(windows)]
        if let Some(group) = self.launch.group {
            use std::os::windows::{io::AsRawHandle, process::CommandExt};
            let mut child = self.command.creation_flags(super::platform::SUSPENDED).spawn()?;
            if let Err(error) = group.assign(child.as_raw_handle(), true) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            return Ok(child);
        }
        self.command.spawn()
    }

    pub fn output(self) -> io::Result<process::Output> {
        #[cfg(windows)]
        if self.launch.group.is_some() {
            self.command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            return self.spawn()?.wait_with_output();
        }
        self.command.output()
    }
}
