//! Multiplexed SSE event broadcast hub (`GET /api/v1/events`).

use std::fmt;

use tokio::sync::broadcast;

use crate::dto::SseEventDto;

/// Capacity of the multiplexed SSE broadcast channel.
pub const EVENT_HUB_CAPACITY: usize = 256;

/// Broadcast hub for multiplexed SSE events (`GET /api/v1/events`).
#[derive(Clone)]
pub struct EventHub {
    tx: broadcast::Sender<SseEventDto>,
}

impl fmt::Debug for EventHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventHub")
            .field("receiver_count", &self.tx.receiver_count())
            .finish()
    }
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    /// Creates a new [`EventHub`] with capacity [`EVENT_HUB_CAPACITY`].
    #[must_use]
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_HUB_CAPACITY);
        Self { tx }
    }

    /// Publishes an event to all currently subscribed SSE clients.
    pub fn publish(&self, event: SseEventDto) {
        let _ = self.tx.send(event);
    }

    /// Subscribes to the broadcast stream.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<SseEventDto> {
        self.tx.subscribe()
    }

    /// Returns the number of active subscribers currently attached to this hub.
    #[must_use]
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}
