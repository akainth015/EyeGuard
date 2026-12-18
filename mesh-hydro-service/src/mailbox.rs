//! A single-producer mailbox as a `futures::Stream`.
//!
//! Hydro's embedded input is a stream the host owns. In Lambda, one invocation pushes one heartbeat and
//! then ticks the graph, so the stream never has to wait on a waker: it either has an item or is empty.

use futures::Stream;
use mesh_hydro::{Heartbeat, RequestId};
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

pub type Inbound = (RequestId, Heartbeat);

#[derive(Clone, Default)]
pub struct Mailbox(Arc<Mutex<VecDeque<Inbound>>>);

impl Mailbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, item: Inbound) {
        self.0
            .lock()
            .expect("the mailbox is not poisoned")
            .push_back(item);
    }
}

impl Stream for Mailbox {
    type Item = Inbound;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = self
            .0
            .lock()
            .expect("the mailbox is not poisoned")
            .pop_front();
        next.map_or(Poll::Pending, |item| Poll::Ready(Some(item)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use mesh_hydro::wire;

    fn heartbeat() -> Heartbeat {
        Heartbeat {
            received_at_utc: chrono::DateTime::from_timestamp(1_797_580_800, 0).unwrap(),
            request: wire::HeartbeatRequest {
                protocol_version: wire::PROTOCOL_VERSION.to_owned(),
                mesh_id: "mesh-1".to_owned(),
                installation_id: "device-a".to_owned(),
                device_name: None,
                platform: "windows".to_owned(),
                app_version: "1.0.0".to_owned(),
                last_active_utc: chrono::DateTime::from_timestamp(1_797_580_800, 0).unwrap(),
                planned_break_utc: None,
                is_interruptible: true,
                breaks_paused: false,
                break_interval_minutes: 20,
                break_duration_seconds: 20,
                sent_at_utc: chrono::DateTime::from_timestamp(1_797_580_800, 0).unwrap(),
            },
        }
    }

    #[tokio::test]
    async fn yields_pushed_items_in_order_and_then_waits() {
        let mailbox = Mailbox::new();
        mailbox.push((1, heartbeat()));
        mailbox.push((2, heartbeat()));

        let mut stream = mailbox.clone();
        assert_eq!(stream.next().await.map(|(id, _)| id), Some(1));
        assert_eq!(stream.next().await.map(|(id, _)| id), Some(2));
        assert!(futures::poll!(stream.next()).is_pending());
    }
}
