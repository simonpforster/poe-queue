//! In-process fan-out of domain events to the WebSocket connections watching
//! each group (ADR 0008).

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::broadcast;

use poe_queue_application::port::outbound::events::EventPublisher;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::value::GroupId;

/// Events queued per group before a slow subscriber starts missing them. A
/// subscriber that lags just re-renders, so this only bounds memory.
const CHANNEL_CAPACITY: usize = 16;

/// One `tokio::sync::broadcast` channel per watched group, created on first
/// subscribe and dropped once nobody is listening.
#[derive(Default)]
pub struct GroupBroadcaster {
    channels: Mutex<HashMap<GroupId, broadcast::Sender<DomainEvent>>>,
}

impl GroupBroadcaster {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self, group_id: &GroupId) -> broadcast::Receiver<DomainEvent> {
        self.channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(group_id.clone())
            .or_insert_with(|| broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe()
    }

    #[cfg(test)]
    fn channel_count(&self) -> usize {
        self.channels.lock().unwrap().len()
    }
}

impl EventPublisher for GroupBroadcaster {
    fn publish(&self, event: DomainEvent) {
        let mut channels = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match event.group_id() {
            Some(group_id) => {
                let Some(tx) = channels.get(group_id) else {
                    return;
                };
                // `send` only fails when every receiver has gone.
                if tx.send(event.clone()).is_err() {
                    channels.remove(group_id);
                }
            }
            None => channels.retain(|_, tx| tx.send(event.clone()).is_ok()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(group_id: &GroupId) -> DomainEvent {
        DomainEvent::QueueChanged {
            group_id: group_id.clone(),
        }
    }

    #[tokio::test]
    async fn delivers_to_subscribers_of_that_group_only() {
        let b = GroupBroadcaster::new();
        let (g1, g2) = (GroupId::new(), GroupId::new());
        let mut a = b.subscribe(&g1);
        let mut c = b.subscribe(&g1);
        let mut other = b.subscribe(&g2);

        b.publish(changed(&g1));
        assert_eq!(a.recv().await.unwrap(), changed(&g1));
        assert_eq!(c.recv().await.unwrap(), changed(&g1));
        assert!(other.try_recv().is_err());

        b.publish(DomainEvent::PricesRefreshed);
        assert_eq!(a.recv().await.unwrap(), DomainEvent::PricesRefreshed);
        assert_eq!(other.recv().await.unwrap(), DomainEvent::PricesRefreshed);
    }

    #[tokio::test]
    async fn unwatched_channels_are_dropped() {
        let b = GroupBroadcaster::new();
        let (g1, g2) = (GroupId::new(), GroupId::new());

        // Publishing to a group nobody watches creates nothing.
        b.publish(changed(&g1));
        assert_eq!(b.channel_count(), 0);

        drop(b.subscribe(&g1));
        drop(b.subscribe(&g2));
        assert_eq!(b.channel_count(), 2);
        b.publish(changed(&g1));
        assert_eq!(b.channel_count(), 1);
        b.publish(DomainEvent::PricesRefreshed);
        assert_eq!(b.channel_count(), 0);
    }
}
