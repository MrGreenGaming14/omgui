use super::{Message, hover};
use futures::{SinkExt, Stream, future::{BoxFuture, MaybeDone, maybe_done}};
use omgui_contracts_base::surface::{Input, InputEvent, Surface};
use omgui_util::error::Result;
use std::{collections::VecDeque, future::{Future, poll_fn}, pin::Pin, sync::Arc, task::Poll};

pub(super) fn deliver(surface: Arc<dyn Surface>, inputs: hover::Receiver) -> impl Stream<Item = Message> {
    let depth = surface.wheel_pipeline_depth();
    pump(surface, inputs, depth, |surface, event| surface.input(event))
}

fn pump<T: Send + Sync + 'static>(
    target: T, mut inputs: hover::Receiver, depth: usize,
    send: for<'a> fn(&'a T, InputEvent) -> BoxFuture<'a, Result<()>>,
) -> impl Stream<Item = Message> + Send + 'static {
    iced::stream::channel(1, async move |mut errors| {
        let mut wheels = VecDeque::new();
        let mut draining = false;
        loop {
            let event = if wheels.is_empty() {
                draining = false;
                let Some(event) = inputs.recv().await else { break };
                event
            } else {
                let may_accept = !draining && wheels.len() < depth;
                tokio::select! {
                    biased;
                    result = wheel_ack(&mut wheels) => {
                        if let Err(e) = result && errors.send(Message::Failed(e.msg)).await.is_err() { break }
                        continue;
                    }
                    event = inputs.recv_wheel(), if may_accept => {
                        let Some(event) = event else {
                            draining = true;
                            continue;
                        };
                        event
                    }
                }
            };
            if depth > 1 && matches!(event.input, Input::Scroll { .. }) {
                wheels.push_back(maybe_done(send(&target, event)));
            } else if let Err(e) = send(&target, event).await && errors.send(Message::Failed(e.msg)).await.is_err() {
                break;
            }
        }
    })
}

async fn wheel_ack(wheels: &mut VecDeque<MaybeDone<BoxFuture<'_, Result<()>>>>) -> Result<()> {
    poll_fn(|cx| {
        // The first poll submits each command; submit in enqueue order even when
        // earlier commands are still waiting for an ACK. Retire in that order too.
        for wheel in &mut *wheels { let _ = Pin::new(wheel).poll(cx); }
        let Some(result) = wheels.front_mut().and_then(|wheel| Pin::new(wheel).take_output()) else { return Poll::Pending };
        wheels.pop_front();
        Poll::Ready(result)
    }).await
}

#[cfg(test)]
mod tests;
