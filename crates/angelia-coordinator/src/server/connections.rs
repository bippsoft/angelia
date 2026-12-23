//! The daemon connections this coordinator replica holds, under ADR 0047.
//!
//! Each open daemon WebSocket registers here under its daemon id, and the
//! registry keeps one connection per daemon. A daemon that connects again
//! replaces its earlier connection, which then closes with
//! [`CLOSE_DAEMON_REPLACED`]. That covers a daemon that reconnects before
//! the coordinator has noticed its old connection die.
//!
//! [`DaemonConnections::send`] queues a text message for a daemon's
//! connection to write. Routing between clients and daemons in #27 delivers
//! through it. This is the in-process delivery of ADR 0009, so a daemon
//! connected to another replica is not found here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::mpsc;

use crate::storage::DaemonId;

/// The close code sent to a connection that a newer connection of the same
/// daemon replaced.
pub const CLOSE_DAEMON_REPLACED: u16 = 4004;

/// Messages queued for one connection before [`DaemonConnections::send`] waits.
const QUEUE: usize = 64;

/// The daemon is not connected to this replica.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("the daemon is not connected to this coordinator")]
pub struct NotConnected;

/// The open daemon connections, one per daemon.
#[derive(Default)]
pub struct DaemonConnections {
    open: Mutex<HashMap<DaemonId, Open>>,
    next: AtomicU64,
}

struct Open {
    connection: u64,
    queue: mpsc::Sender<String>,
}

/// One registered connection, which leaves the registry on drop.
pub(super) struct Registration<'a> {
    connections: &'a DaemonConnections,
    daemon: DaemonId,
    connection: u64,
    /// Messages to write. It ends once a newer connection replaces this one.
    pub(super) queue: mpsc::Receiver<String>,
}

impl DaemonConnections {
    /// Registers a new connection of `daemon`, replacing any earlier one.
    /// The earlier connection's queue ends, which tells it to close.
    pub(super) fn register(&self, daemon: DaemonId) -> Registration<'_> {
        let connection = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, queue) = mpsc::channel(QUEUE);
        let replaced = self.lock().insert(
            daemon,
            Open {
                connection,
                queue: sender,
            },
        );
        if replaced.is_some() {
            tracing::info!(%daemon, "a new connection replaces the daemon's earlier one");
        }
        Registration {
            connections: self,
            daemon,
            connection,
            queue,
        }
    }

    /// Queues `text` for the connection of `daemon`, waiting while its queue
    /// is full.
    pub async fn send(&self, daemon: DaemonId, text: String) -> Result<(), NotConnected> {
        let queue = self
            .lock()
            .get(&daemon)
            .map(|open| open.queue.clone())
            .ok_or(NotConnected)?;
        queue.send(text).await.map_err(|_| NotConnected)
    }

    /// Whether `daemon` has a connection to this replica.
    pub fn is_connected(&self, daemon: DaemonId) -> bool {
        self.lock().contains_key(&daemon)
    }

    /// The daemons connected to this replica, in id order.
    pub fn connected(&self) -> Vec<DaemonId> {
        let mut daemons: Vec<_> = self.lock().keys().copied().collect();
        daemons.sort_unstable();
        daemons
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<DaemonId, Open>> {
        // No code panics while holding the lock, so a poisoned map is intact.
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut open = self.connections.lock();
        // A newer connection may hold the entry, and it stays.
        if open
            .get(&self.daemon)
            .is_some_and(|entry| entry.connection == self.connection)
        {
            open.remove(&self.daemon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_connection_per_daemon_and_the_newest_wins() {
        let connections = DaemonConnections::default();
        let daemon = DaemonId::generate();
        let other = DaemonId::generate();
        assert_eq!(
            connections.send(daemon, "x".into()).await,
            Err(NotConnected)
        );

        let mut first = connections.register(daemon);
        connections.send(daemon, "one".into()).await.unwrap();
        assert_eq!(first.queue.recv().await.as_deref(), Some("one"));

        let mut second = connections.register(daemon);
        // The replaced connection's queue ends.
        assert_eq!(first.queue.recv().await, None);
        connections.send(daemon, "two".into()).await.unwrap();
        assert_eq!(second.queue.recv().await.as_deref(), Some("two"));

        // Dropping the replaced registration leaves the newer one in place.
        drop(first);
        assert!(connections.is_connected(daemon));
        let kept = connections.register(other);
        let mut expected = vec![daemon, other];
        expected.sort_unstable();
        assert_eq!(connections.connected(), expected);

        drop(second);
        assert!(!connections.is_connected(daemon));
        assert_eq!(connections.connected(), vec![other]);
        drop(kept);
        assert!(connections.connected().is_empty());
    }
}
