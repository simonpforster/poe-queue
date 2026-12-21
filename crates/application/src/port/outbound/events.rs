use poe_queue_domain::event::DomainEvent;

/// Tells interested parties that something changed, after the change is saved.
///
/// Publishing never fails and never blocks: delivery is best-effort, and a
/// subscriber that misses an event catches up on the next one because events
/// only signal that state should be re-read (ADR 0008).
pub trait EventPublisher: Send + Sync {
    fn publish(&self, event: DomainEvent);
}

/// Remembers what was published, for use-case tests.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RecordedEvents(std::sync::Mutex<Vec<DomainEvent>>);

#[cfg(test)]
impl RecordedEvents {
    pub(crate) fn take(&self) -> Vec<DomainEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

#[cfg(test)]
impl EventPublisher for RecordedEvents {
    fn publish(&self, event: DomainEvent) {
        self.0.lock().unwrap().push(event);
    }
}
