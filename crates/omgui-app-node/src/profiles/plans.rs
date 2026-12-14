//! Native retention of prepared button runs.
//!
//! A renderer only ever receives a plan id. The shell text, the profile source
//! digest and the working directory stay here, so a later `run` call can only
//! execute the exact action the host prepared and the user approved.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omgui_settings::app::Origin;
use omgui_util::text::random_hex;
use tokio::sync::watch;

/// Concurrent prepared runs per workspace.
pub(crate) const MAX_PLANS: usize = 8;

/// How long an approved plan may wait before it must be prepared again.
pub(crate) const PLAN_TTL: Duration = Duration::from_secs(5 * 60);

/// Where a plan's shell working directory came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Workspace {
    /// A saved local session; its journal owns the folder.
    Session { id: String },
    /// A project with a folder in the native project store.
    Project { name: String },
}

pub(crate) struct PlanSpec {
    pub profile: String,
    pub button: String,
    pub digest: String,
    pub origin: Origin,
    pub cwd: Option<PathBuf>,
    pub workspace: Option<Workspace>,
    /// Aligned with the prepared action list; only shell actions have a command.
    pub commands: Vec<Option<String>>,
    pub ttl: Duration,
}

pub(crate) struct Plan {
    pub profile: String,
    pub button: String,
    pub digest: String,
    pub origin: Origin,
    pub cwd: Option<PathBuf>,
    pub workspace: Option<Workspace>,
    commands: Vec<Option<String>>,
    used: Mutex<Vec<bool>>,
    running: AtomicBool,
    failed: AtomicBool,
    expires: Instant,
    cancel: watch::Sender<bool>,
}

impl Plan {
    fn new(spec: PlanSpec, now: Instant) -> Self {
        let used = vec![false; spec.commands.len()];
        Self {
            profile: spec.profile,
            button: spec.button,
            digest: spec.digest,
            origin: spec.origin,
            cwd: spec.cwd,
            workspace: spec.workspace,
            commands: spec.commands,
            used: Mutex::new(used),
            running: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            expires: now + spec.ttl,
            cancel: watch::channel(false).0,
        }
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.expires
    }

    /// Claims one prepared shell action for this run. The claim marks the
    /// action used before the process starts, so a crashed run cannot retry it.
    pub(crate) fn claim(&self, index: usize) -> Result<String, String> {
        if self.expired() {
            return Err("This button run has expired; run the button again".into());
        }
        if self.failed.load(Ordering::SeqCst) {
            return Err("This button run has stopped; run the button again".into());
        }
        let command = self.commands.get(index).and_then(Option::as_ref)
            .ok_or_else(|| "That action is not a prepared shell command".to_owned())?
            .clone();
        let mut used = self.used.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if used[index] {
            return Err("That shell action already ran; run the button again".into());
        }
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("A shell action from this button is still running".into());
        }
        used[index] = true;
        drop(used);
        Ok(command)
    }

    pub(crate) fn release(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Stops the run after a failure or a revocation. No further action runs.
    pub(crate) fn fail(&self) {
        self.failed.store(true, Ordering::SeqCst);
        self.cancel.send_replace(true);
        self.release();
    }

    /// Sticky: a receiver that subscribes later still observes the stop.
    pub(crate) fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    /// A sticky stop receiver for the process runner.
    pub(crate) fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }
}

/// All prepared runs of one desktop workspace.
#[derive(Default)]
pub(crate) struct ButtonPlans {
    plans: Mutex<HashMap<String, Arc<Plan>>>,
    closed: AtomicBool,
}

impl ButtonPlans {
    /// Retains one prepared run and returns its opaque id.
    pub(crate) fn insert(&self, spec: PlanSpec) -> Result<(String, Arc<Plan>), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("The desktop workspace has shut down".into());
        }
        let mut plans = self.plans.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        plans.retain(|_, plan| !plan.expired());
        if plans.len() >= MAX_PLANS {
            return Err("Too many button runs are waiting; finish or cancel one first".into());
        }
        if plans.values().any(|plan| plan.profile == spec.profile && plan.button == spec.button) {
            return Err(format!("Button `{}` is already running or waiting for confirmation", spec.button));
        }
        let id = loop {
            let id = random_hex(16);
            if !plans.contains_key(&id) { break id; }
        };
        let plan = Arc::new(Plan::new(spec, Instant::now()));
        plans.insert(id.clone(), Arc::clone(&plan));
        Ok((id, plan))
    }

    /// Looks up a live plan, dropping it once its approval has expired.
    pub(crate) fn get(&self, id: &str) -> Result<Arc<Plan>, String> {
        let mut plans = self.plans.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(plan) = plans.get(id).cloned() else {
            return Err("This button run is no longer waiting; run the button again".into());
        };
        if plan.expired() {
            plans.remove(id);
            plan.cancel();
            return Err("This button run has expired; run the button again".into());
        }
        Ok(plan)
    }

    /// Frees a plan, stopping any shell it still has in flight.
    pub(crate) fn finish(&self, id: &str) {
        let plan = self.plans.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id);
        if let Some(plan) = plan { plan.cancel(); }
    }

    /// Stops every plan and refuses new ones; called from workspace shutdown.
    pub(crate) fn close_all(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let plans = std::mem::take(&mut *self.plans.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for plan in plans.into_values() { plan.cancel(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(commands: &[Option<&str>]) -> PlanSpec {
        PlanSpec {
            profile: "default".into(),
            button: "run".into(),
            digest: "digest".into(),
            origin: Origin::Local,
            cwd: Some(PathBuf::from("/work")),
            workspace: Some(Workspace::Project { name: "work".into() }),
            commands: commands.iter().map(|command| command.map(str::to_owned)).collect(),
            ttl: PLAN_TTL,
        }
    }

    fn named(mut spec: PlanSpec, button: &str) -> PlanSpec {
        spec.button = button.into();
        spec
    }

    fn error<T>(result: Result<T, String>) -> String {
        match result {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
        }
    }

    #[test]
    fn shell_actions_run_once_and_only_the_prepared_text() {
        let plans = ButtonPlans::default();
        let (id, plan) = plans.insert(spec(&[Some("echo one"), Some("echo two")])).unwrap();
        assert_eq!(plan.claim(0).unwrap(), "echo one");
        plan.release();
        assert!(error(plan.claim(0)).contains("already ran"));
        assert!(error(plan.claim(2)).contains("not a prepared shell command"));

        let (_id, serial) = plans.insert(named(spec(&[Some("echo one"), Some("echo two")]), "serial")).unwrap();
        assert_eq!(serial.claim(0).unwrap(), "echo one");
        assert!(error(serial.claim(1)).contains("still running"), "one shell at a time");
        serial.release();
        assert_eq!(serial.claim(1).unwrap(), "echo two");
        serial.release();

        assert!(!plan.is_cancelled());
        plans.finish(&id);
        assert!(plan.is_cancelled(), "finishing stops a running shell");
        assert!(error(plans.get(&id)).contains("no longer waiting"));
    }

    #[test]
    fn failed_runs_stop_and_cannot_reuse_an_action() {
        let plans = ButtonPlans::default();
        let (_id, plan) = plans.insert(spec(&[Some("echo one"), Some("echo two")])).unwrap();
        assert_eq!(plan.claim(0).unwrap(), "echo one");
        plan.fail();
        assert!(plan.is_cancelled());
        assert!(error(plan.claim(1)).contains("stopped"));
    }

    #[test]
    fn expired_plans_are_rejected_and_dropped() {
        let expired = || {
            let mut plan = spec(&[Some("echo one")]);
            plan.ttl = Duration::ZERO;
            plan
        };
        let plans = ButtonPlans::default();
        let (id, plan) = plans.insert(expired()).unwrap();
        let stop = plan.cancel_receiver();
        assert!(error(plans.get(&id)).contains("expired"));
        assert!(*stop.borrow(), "an expired approval must stop an in-flight action");
        assert!(error(plans.get(&id)).contains("no longer waiting"));
        assert!(error(plan.claim(0)).contains("expired"));
        let plans = ButtonPlans::default();
        plans.insert(expired()).unwrap();
        assert!(plans.insert(spec(&[None])).is_ok(), "expired plans never block a new one");
    }

    #[test]
    fn plans_are_bounded_and_unique_per_button() {
        let plans = ButtonPlans::default();
        assert!(plans.insert(spec(&[None])).is_ok());
        assert!(error(plans.insert(spec(&[None]))).contains("already running"));

        let mut ids = Vec::new();
        for index in 1..MAX_PLANS {
            ids.push(plans.insert(named(spec(&[None]), &format!("run-{index}"))).unwrap().0);
        }
        let message = error(plans.insert(named(spec(&[None]), "overflow")));
        assert!(message.contains("Too many"), "{message}");

        plans.finish(&ids[0]);
        assert!(plans.insert(named(spec(&[None]), "after-finish")).is_ok());
    }

    #[test]
    fn closing_the_workspace_cancels_everything() {
        let plans = ButtonPlans::default();
        let first = plans.insert(spec(&[Some("echo one")])).unwrap();
        let second = plans.insert(named(spec(&[Some("echo two")]), "other")).unwrap();
        let subscribers = [first.1.cancel_receiver(), second.1.cancel_receiver()];
        plans.close_all();
        assert!(subscribers.iter().all(|stop| *stop.borrow()), "both pending approvals must stop");
        for (id, plan) in [first, second] {
            assert!(*plan.cancel_receiver().borrow(), "cancellation is sticky for a late subscriber");
            assert!(error(plans.get(&id)).contains("no longer waiting"));
        }
        assert!(error(plans.insert(named(spec(&[None]), "new"))).contains("shut down"));
    }
}
