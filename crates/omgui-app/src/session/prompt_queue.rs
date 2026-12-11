use std::collections::VecDeque;

use omgui_core::{Role, Value};
use tokio::sync::{broadcast, oneshot};

use super::*;
use crate::delegation::sessions::dom_busy;

const MAX_QUEUED_PROMPTS: usize = 32;
type Delivery = Result<(), DeliveryError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptMode { Steer, Queue }

#[derive(Debug)]
pub enum PromptDelivery {
    Sent,
    /// Accepted into this binding's FIFO. The receiver reports later dispatch,
    /// including a definite rejection if the session closes before dispatch.
    Queued(oneshot::Receiver<Delivery>),
}

pub(super) enum Admission {
    Send(Prompt),
    Queued(oneshot::Receiver<Delivery>),
}

struct QueuedPrompt {
    sequence: u64,
    prompt: Prompt,
    receipt: oneshot::Sender<Delivery>,
}

#[derive(Default)]
pub(super) struct PromptQueue {
    sequence: u64,
    prompts: VecDeque<QueuedPrompt>,
    task: Option<AbortHandle>,
}

impl PromptQueue {
    fn reject(&mut self, error: Error) -> usize {
        let count = self.prompts.len();
        for queued in self.prompts.drain(..) {
            let _ = queued.receipt.send(Err(DeliveryError::Rejected(error.clone())));
        }
        count
    }

    pub(super) fn reject_undelivered(&mut self, writer: &SessionWriter) {
        let count = self.reject(Error::new(Errc::Closed, "The session closed before sending the queued message"));
        report_undelivered(writer, count);
    }
}

impl Drop for PromptQueue {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() { task.abort(); }
        self.reject(Error::new(Errc::Closed, "The session closed before sending the queued message"));
    }
}

pub(super) fn busy(running: &dyn HarnessSession, writer: &SessionWriter) -> bool {
    running.state() != SessionState::Idle || running.has_pending_input() || writer.with_dom(dom_busy)
}

impl Application {
    /// Pending prompts in delivery order. Never expose attachment bytes or paths.
    pub fn visit_queued_prompts(&self, id: &str, mut visit: impl FnMut(u64, &str, usize)) {
        let Some(slot) = self.existing_slot(id) else { return };
        let state = slot.state.locked();
        let Some(bound) = &state.bound else { return };
        if state.closing || bound.running.state() == SessionState::Closed { return }
        for queued in &bound.prompts.prompts {
            visit(queued.sequence, &queued.prompt.text, queued.prompt.sent_images.len());
        }
    }

    pub(super) fn admit_prompt(&self, id: &str, slot: &Slot, running: &Arc<dyn HarnessSession>, busy: bool, prompt: Prompt)
        -> Result<Admission, DeliveryError>
    {
        let mut state = slot.state.locked();
        let queue = current_queue(&mut state, running).ok_or_else(|| DeliveryError::Rejected(missing_binding(id)))?;
        if !busy && queue.prompts.is_empty() { return Ok(Admission::Send(prompt)); }
        if queue.prompts.len() == MAX_QUEUED_PROMPTS {
            return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "This session's message queue is full")));
        }
        let (receipt, received) = oneshot::channel();
        queue.sequence += 1;
        queue.prompts.push_back(QueuedPrompt { sequence: queue.sequence, prompt, receipt });
        if queue.task.is_none() {
            let task = tokio::spawn(drain(Arc::downgrade(&self.0), id.to_owned(), running.clone(), self.subscribe()));
            queue.task = Some(task.abort_handle());
        }
        Ok(Admission::Queued(received))
    }
}

fn current_queue<'a>(state: &'a mut SlotState, running: &Arc<dyn HarnessSession>) -> Option<&'a mut PromptQueue> {
    state.bound.as_mut().filter(|bound| Arc::ptr_eq(&bound.running, running)).map(|bound| &mut bound.prompts)
}

enum Drain { Done, Sent, WaitHarness, WaitJournal }

async fn drain(inner: Weak<crate::Inner>, id: String, running: Arc<dyn HarnessSession>, mut events: broadcast::Receiver<AppEvent>) {
    let result = 'draining: loop {
        let Some(app) = inner.upgrade().map(Application) else { return; };
        let next = dispatch_next(&app, &id, &running).await;
        drop(app);
        match next {
            Ok(Drain::Done) => return,
            Ok(Drain::Sent) => {}
            Ok(Drain::WaitHarness) => {
                if let Err(error) = running.wait_idle().await { break error; }
            }
            Ok(Drain::WaitJournal) => loop {
                let event = tokio::select! {
                    () = running.wait_closed() => break 'draining Error::new(Errc::Closed, "The session closed before sending the queued message"),
                    event = events.recv() => event,
                };
                match event {
                    Ok(AppEvent::Journal { session, .. }) if session == id => break,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            },
            Err(error) => break error,
        }
    };
    let Some(app) = inner.upgrade().map(Application) else { return; };
    let Some(slot) = app.existing_slot(&id) else { return; };
    let mut state = slot.state.locked();
    let Some(bound) = state.bound.as_mut().filter(|bound| Arc::ptr_eq(&bound.running, &running)) else { return; };
    bound.prompts.task = None;
    let count = bound.prompts.reject(result);
    let writer = bound.writer.clone();
    drop(state);
    report_undelivered(&writer, count);
}

fn report_undelivered(writer: &SessionWriter, count: usize) {
    let message = match count {
        0 => return,
        1 => "One queued message was not sent because the session stopped.".to_owned(),
        _ => format!("{count} queued messages were not sent because the session stopped."),
    };
    record_problem(writer, message);
}

fn record_problem(writer: &SessionWriter, message: String) {
    let root = writer.with_dom(|dom| dom.root().map(|root| root.id));
    if let Some(root) = root {
        let attrs = [(attr::ROLE, Value::from(Role::System))];
        if let Err(error) = writer.commit(Draft::insert(root, ElementKind::Message, attrs, message)) {
            tracing::warn!(%error, "could not record a queued message delivery failure");
        }
    }
}

async fn dispatch_next(app: &Application, id: &str, expected: &Arc<dyn HarnessSession>) -> Result<Drain> {
    let slot = app.existing_slot(id).ok_or_else(|| missing_binding(id))?;
    let _serial = slot.send.lock().await;
    let _lane = slot.lane.read().await;
    {
        let mut state = slot.state.locked();
        let Some(queue) = current_queue(&mut state, expected) else { return Ok(Drain::Done); };
        if queue.prompts.is_empty() {
            queue.task = None;
            return Ok(Drain::Done);
        }
    }
    let (running, live) = app.running_journal(id, &slot)?;
    check_binding(&running, Some(expected))?;
    if running.state() != SessionState::Idle { return Ok(Drain::WaitHarness); }
    if running.has_pending_input() || live.writer.with_dom(dom_busy) { return Ok(Drain::WaitJournal); }
    let queued = current_queue(&mut slot.state.locked(), &running).and_then(|queue| queue.prompts.pop_front());
    let Some(QueuedPrompt { prompt, receipt, .. }) = queued else { return Ok(Drain::Done); };
    let delivery = match app.require_adapter(running.harness()).and_then(|reg| app.check_send_plan(&reg, &running, &live)) {
        Ok(plan) => app.dispatch_prompt(id, &running, &live, plan, true, prompt, None).await,
        Err(error) => Err(DeliveryError::Rejected(error)),
    };
    if let Err(error) = &delivery {
        let message = match error {
            DeliveryError::Rejected(error) => format!("Could not send a queued message: {error}"),
            DeliveryError::Uncertain(error) => format!("Could not confirm delivery of a queued message: {error}"),
        };
        app.publish(AppEvent::Problem { session: id.to_owned(), message: message.clone() });
        record_problem(&live.writer, message);
    }
    let _ = receipt.send(delivery);
    Ok(Drain::Sent)
}
