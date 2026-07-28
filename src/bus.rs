//! Fan-out of unsolicited CDP events (Network, Tracing) to WebSocket sessions.

use crate::cdp::CdpEvent;
use parking_lot::Mutex;
use std::sync::Arc;

/// Broadcast CDP events to all attached inspector clients.
///
/// Requires the `server` feature (tokio). Also keeps a small recent buffer for tests.
#[derive(Clone)]
pub struct EventBus {
    #[cfg(feature = "server")]
    tx: tokio::sync::broadcast::Sender<CdpEvent>,
    /// Last N events for unit tests / late attach replay helpers.
    recent: Arc<Mutex<Vec<CdpEvent>>>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        #[cfg(feature = "server")]
        let (tx, _) = tokio::sync::broadcast::channel(capacity.max(16));
        Self {
            #[cfg(feature = "server")]
            tx,
            recent: Arc::new(Mutex::new(Vec::with_capacity(64))),
        }
    }

    pub fn emit(&self, event: CdpEvent) {
        {
            let mut r = self.recent.lock();
            r.push(event.clone());
            if r.len() > 256 {
                let drain = r.len() - 256;
                r.drain(0..drain);
            }
        }
        #[cfg(feature = "server")]
        {
            let _ = self.tx.send(event);
        }
        #[cfg(not(feature = "server"))]
        {
            let _ = event;
        }
    }

    pub fn emit_many(&self, events: impl IntoIterator<Item = CdpEvent>) {
        for e in events {
            self.emit(e);
        }
    }

    #[cfg(feature = "server")]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<CdpEvent> {
        self.tx.subscribe()
    }

    /// Drain recent events (for tests).
    pub fn take_recent(&self) -> Vec<CdpEvent> {
        std::mem::take(&mut *self.recent.lock())
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(256)
    }
}
