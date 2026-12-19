use std::{collections::VecDeque, sync::Arc, time::Duration};

use omgui_core_api::NodeId;
use omgui_workload::{PressureState, PressureStatus, TaskBudget, pressure_status, task_budget};
use omgui_harness_api::workspace::{LaunchAdmissionStatus, LaunchQueueCounts};

use super::{Delegate, Effects, Runtime, launch_review};
use crate::Application;

pub(crate) const SESSION_TASKS: u64 = 128;
pub(crate) const PROGRAM_TASKS: u64 = 16;
const TASK_HEADROOM: u64 = 64;

pub(crate) enum Entry {
    Delegate { id: String, parent: String, call: NodeId, args: Box<Delegate> },
    Review(String),
    Extension { owner: String, session: String, request: String, program: bool },
}

pub(crate) enum Attempt {
    Done(Effects),
    Launched(Effects),
    Retry(Effects),
}

#[derive(Default)]
pub(crate) struct Queue {
    entries: VecDeque<Entry>,
    recovering: bool,
    last_launch: Option<u64>,
    would_defer: u64,
    timer: bool,
    driving: bool,
    pub stopped: bool,
    #[cfg(test)]
    reading: Option<PressureStatus>,
    #[cfg(test)]
    task_reading: Option<Option<TaskBudget>>,
}

impl Queue {
    pub(super) fn read(&self) -> PressureStatus {
        #[cfg(test)]
        if let Some(reading) = self.reading { return reading; }
        pressure_status()
    }

    fn task_reading(&self) -> Option<TaskBudget> {
        #[cfg(test)]
        if let Some(reading) = self.task_reading { return reading; }
        task_budget()
    }

    pub(crate) fn has_task_room(&self, need: u64) -> bool {
        let Some(budget) = self.task_reading() else { return true; };
        let Some(remaining) = need.checked_add(TASK_HEADROOM).and_then(|required| budget.limit.checked_sub(required)) else {
            return true;
        };
        budget.current <= remaining
    }

    fn blocked(&mut self, reading: PressureStatus) -> bool {
        if self.stopped { return true; }
        if !reading.enforce { return false; }
        if reading.state == PressureState::Hold { self.recovering = true; return true; }
        if self.recovering && self.last_launch == Some(reading.sample_seq) { return true; }
        if self.entries.is_empty() { self.recovering = false; }
        false
    }

    pub fn should_defer(&mut self) -> bool {
        let reading = self.read();
        self.blocked(reading) || reading.enforce && self.recovering && !self.entries.is_empty()
    }

    fn launched(&mut self, reading: PressureStatus) {
        if reading.enforce {
            if self.recovering { self.last_launch = Some(reading.sample_seq); }
        } else if reading.state == PressureState::Hold {
            self.would_defer = self.would_defer.saturating_add(1);
            tracing::debug!(sample_seq = reading.sample_seq, "background launch would be deferred by memory pressure");
        }
    }

    pub fn launched_direct(&mut self) { self.launched(self.read()); }

    pub fn push(&mut self, entry: Entry) {
        if let Entry::Extension { owner, request, .. } = &entry {
            self.withdraw(owner, Some(request));
        }
        self.entries.push_back(entry);
    }

    pub(crate) fn withdraw(&mut self, owner: &str, request: Option<&str>) {
        self.entries.retain(|entry| !matches!(entry, Entry::Extension { owner: id, request: key, .. }
            if id == owner && request.is_none_or(|request| request == key)));
    }

    pub fn delegate_queue_full(&self) -> bool {
        self.entries.iter().filter(|entry| matches!(entry, Entry::Delegate { .. })).take(128).count() == 128
    }

    pub fn remove_child(&mut self, id: &str) {
        self.entries.retain(|entry| match entry {
            Entry::Delegate { id: queued, .. } | Entry::Review(queued) => queued != id,
            _ => true,
        });
    }

    pub(super) fn status(&self, pressure: PressureStatus) -> LaunchAdmissionStatus {
        let mut queued = LaunchQueueCounts::default();
        for entry in &self.entries {
            match entry {
                Entry::Delegate { .. } => queued.delegates += 1,
                Entry::Review(_) => queued.launch_reviews += 1,
                Entry::Extension { program: false, .. } => queued.extension_agents += 1,
                Entry::Extension { program: true, .. } => queued.extension_programs += 1,
            }
        }
        let recovering = self.recovering && (pressure.state == PressureState::Hold
            || self.last_launch == Some(pressure.sample_seq) || !self.entries.is_empty());
        LaunchAdmissionStatus { queued, recovering, shadow_would_defer: self.would_defer }
    }
}

pub(crate) fn drive(app: &mut Runtime) -> Effects {
    if app.state.admission.driving || app.state.admission.entries.is_empty() { return Effects::none(); }
    app.state.admission.driving = true;
    let mut effects = Vec::new();
    let mut index = 0;
    loop {
        let reading = app.state.admission.read();
        let queue = &mut app.state.admission;
        if index >= queue.entries.len() || queue.blocked(reading) { break; }
        let mut entry = queue.entries.remove(index).unwrap();
        let attempt = match &mut entry {
            Entry::Delegate { id, parent, call, args } => super::resume_delegate(app, id, parent, *call, args),
            Entry::Review(id) => launch_review::resume(app, id),
            Entry::Extension { owner, session, request, program } => crate::extensions::admit(app, owner, session, request, *program),
        };
        match attempt {
            Attempt::Launched(effect) => {
                app.state.admission.launched(reading);
                effects.push(effect);
            }
            Attempt::Done(effect) => effects.push(effect),
            Attempt::Retry(effect) => {
                app.state.admission.entries.insert(index, entry);
                index += 1;
                effects.push(effect);
            }
        }
        index = index.min(app.state.admission.entries.len());
    }
    app.state.admission.driving = false;
    effects.push(wake(app));
    Effects::batch(effects)
}

pub(super) fn wake(app: &mut Runtime) -> Effects {
    let queue = &mut app.state.admission;
    if queue.stopped || queue.entries.is_empty() || std::mem::replace(&mut queue.timer, true) { return Effects::none(); }
    Effects::job(|app| {
        let weak = Arc::downgrade(&app.0);
        async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(app) = weak.upgrade().map(Application) else { return; };
            app.with_orchestration(|runtime| {
                runtime.state.admission.timer = false;
                let effects = drive(runtime);
                runtime.launch(effects);
            });
        }
    })
}

#[cfg(test)]
mod tests;
