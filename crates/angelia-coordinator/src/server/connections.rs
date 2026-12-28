//! The daemon connections this coordinator replica holds, under ADR 0047.
//!
//! Each open daemon WebSocket registers here under its daemon id, and the
//! registry keeps one connection per daemon. A daemon that connects again
//! replaces its earlier connection, which then closes with
//! [`CLOSE_DAEMON_REPLACED`]. That covers a daemon that reconnects before
//! the coordinator has noticed its old connection die.
//!
//! [`DaemonConnections::send`] queues a text message for a daemon's
//! connection to write. Each entry also holds the daemon's tenant and the
//! client requests it has not answered yet, which the router of ADR 0051
//! answers for it when the connection ends.
//!
//! [`ClientConnections`] holds the client connections under the
//! [`ClientId`] the coordinator gives each one. A client whose queue is full
//! leaves the registry and closes with [`CLOSE_CLIENT_BEHIND`], so a slow
//! client never holds up a daemon.
//!
//! This is the in-process delivery of ADR 0009, so a connection to another
//! replica is not found here.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use angelia_protocol::{ClientId, Id, Routing, TenantId};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::storage::DaemonId;

/// The close code sent to a connection that a newer connection of the same
/// daemon replaced.
pub const CLOSE_DAEMON_REPLACED: u16 = 4004;

/// The close code sent to a client connection whose queue filled up.
pub const CLOSE_CLIENT_BEHIND: u16 = 4005;

/// Messages queued for one connection before [`DaemonConnections::send`] waits.
const QUEUE: usize = 64;

/// Messages queued for one client before it counts as behind.
const CLIENT_QUEUE: usize = 256;

/// The client requests a daemon connection has not answered, each under its
/// client and JSON-RPC id with the routing it arrived with.
pub(super) type Pending = Mutex<HashMap<(ClientId, Id), Routing>>;

/// Locks a map no code panics while holding, so a poisoned one is intact.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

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
    tenant: TenantId,
    queue: mpsc::Sender<String>,
    pending: Arc<Pending>,
}

/// One registered connection, which leaves the registry on drop.
pub(super) struct Registration<'a> {
    connections: &'a DaemonConnections,
    daemon: DaemonId,
    connection: u64,
    /// Messages to write. It ends once a newer connection replaces this one.
    pub(super) queue: mpsc::Receiver<String>,
    /// The client requests this connection carried and the daemon has not answered.
    pub(super) pending: Arc<Pending>,
}

impl DaemonConnections {
    /// Registers a new connection of `daemon` in `tenant`, replacing any
    /// earlier one. The earlier connection's queue ends, which tells it to close.
    pub(super) fn register(&self, daemon: DaemonId, tenant: TenantId) -> Registration<'_> {
        let connection = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, queue) = mpsc::channel(QUEUE);
        let pending = Arc::default();
        let replaced = self.lock().insert(
            daemon,
            Open {
                connection,
                tenant,
                queue: sender,
                pending: Arc::clone(&pending),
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
            pending,
        }
    }

    /// Queues `text` for `daemon` when it belongs to `tenant`, as
    /// [`DaemonConnections::send`] does. A request in `awaiting` counts as
    /// pending on the connection until the daemon answers it. When the
    /// connection ends first and already answered the request for the
    /// daemon, this returns `Ok`, so the client gets one answer.
    pub(super) async fn send_within(
        &self,
        tenant: &TenantId,
        daemon: DaemonId,
        awaiting: Option<((ClientId, Id), Routing)>,
        text: String,
    ) -> Result<(), NotConnected> {
        let (queue, pending) = self
            .lock()
            .get(&daemon)
            .filter(|open| open.tenant == *tenant)
            .map(|open| (open.queue.clone(), Arc::clone(&open.pending)))
            .ok_or(NotConnected)?;
        let key = awaiting.map(|(key, routing)| {
            lock(&pending).insert(key.clone(), routing);
            key
        });
        if queue.send(text).await.is_ok() {
            return Ok(());
        }
        match key {
            Some(key) if lock(&pending).remove(&key).is_none() => Ok(()),
            _ => Err(NotConnected),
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

    fn lock(&self) -> MutexGuard<'_, HashMap<DaemonId, Open>> {
        lock(&self.open)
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

/// The open client connections, each under the id the coordinator gave it.
#[derive(Default)]
pub struct ClientConnections {
    open: Mutex<HashMap<ClientId, Client>>,
}

struct Client {
    tenant: TenantId,
    queue: mpsc::Sender<String>,
    /// Whether the client asked for `task/changed` with `task/list`.
    tasks: bool,
    /// Whether the client authenticated with `Authorization: Bearer` and
    /// sent no `Origin`, so no browser page opened it.
    native: bool,
}

/// One registered client connection, which leaves the registry on drop.
pub(super) struct ClientRegistration<'a> {
    connections: &'a ClientConnections,
    pub(super) id: ClientId,
    /// Messages to write. It ends once the client falls behind.
    pub(super) queue: mpsc::Receiver<String>,
}

impl ClientConnections {
    /// Registers a new client connection in `tenant` under a new id, native
    /// or not.
    pub(super) fn register(&self, tenant: TenantId, native: bool) -> ClientRegistration<'_> {
        let id = ClientId::from(uuid::Uuid::now_v7().to_string());
        let (sender, queue) = mpsc::channel(CLIENT_QUEUE);
        let client = Client {
            tenant,
            queue: sender,
            tasks: false,
            native,
        };
        lock(&self.open).insert(id.clone(), client);
        ClientRegistration {
            connections: self,
            id,
            queue,
        }
    }

    /// Queues `text` for the client `to` names, or for every client of
    /// `tenant` without it, and never waits. A client in another tenant
    /// gets nothing, and a client whose queue is full leaves the registry.
    pub(super) fn deliver(&self, tenant: &TenantId, to: Option<&ClientId>, text: &str) {
        self.deliver_where(tenant, text, |id, _| to.is_none_or(|to| to == id));
    }

    /// Queues `text` for every native client of `tenant`, as
    /// [`ClientConnections::deliver`] does.
    pub(super) fn deliver_native(&self, tenant: &TenantId, text: &str) {
        self.deliver_where(tenant, text, |_, client| client.native);
    }

    /// Whether `client` is connected and native.
    pub(super) fn is_native(&self, client: &ClientId) -> bool {
        lock(&self.open)
            .get(client)
            .is_some_and(|client| client.native)
    }

    /// Sends `task/changed` to `client` from now on, until it disconnects.
    pub(super) fn subscribe_tasks(&self, client: &ClientId) {
        if let Some(client) = lock(&self.open).get_mut(client) {
            client.tasks = true;
        }
    }

    /// Queues `text` for every client of `tenant` that subscribed to task
    /// changes, as [`ClientConnections::deliver`] does.
    pub(super) fn deliver_tasks(&self, tenant: &TenantId, text: &str) {
        self.deliver_where(tenant, text, |_, client| client.tasks);
    }

    fn deliver_where(
        &self,
        tenant: &TenantId,
        text: &str,
        chosen: impl Fn(&ClientId, &Client) -> bool,
    ) {
        let mut open = lock(&self.open);
        let mut behind = Vec::new();
        for (id, client) in open.iter() {
            if client.tenant != *tenant || !chosen(id, client) {
                continue;
            }
            if let Err(TrySendError::Full(_)) = client.queue.try_send(text.to_owned()) {
                behind.push(id.clone());
            }
        }
        for id in behind {
            tracing::warn!(client = %id, "closing a client that fell behind");
            open.remove(&id);
        }
    }

    /// How many client connections this replica holds.
    pub fn len(&self) -> usize {
        lock(&self.open).len()
    }

    /// Whether this replica holds no client connection.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for ClientRegistration<'_> {
    fn drop(&mut self) {
        lock(&self.connections.open).remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant() -> TenantId {
        TenantId::from("default")
    }

    #[tokio::test]
    async fn one_connection_per_daemon_and_the_newest_wins() {
        let connections = DaemonConnections::default();
        let daemon = DaemonId::generate();
        let other = DaemonId::generate();
        assert_eq!(
            connections.send(daemon, "x".into()).await,
            Err(NotConnected)
        );

        let mut first = connections.register(daemon, tenant());
        connections.send(daemon, "one".into()).await.unwrap();
        assert_eq!(first.queue.recv().await.as_deref(), Some("one"));

        let mut second = connections.register(daemon, tenant());
        // The replaced connection's queue ends.
        assert_eq!(first.queue.recv().await, None);
        connections.send(daemon, "two".into()).await.unwrap();
        assert_eq!(second.queue.recv().await.as_deref(), Some("two"));

        // Dropping the replaced registration leaves the newer one in place.
        drop(first);
        assert!(connections.is_connected(daemon));
        let kept = connections.register(other, tenant());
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

#[cfg(test)]
mod client_tests {
    use super::*;

    #[tokio::test]
    async fn delivery_stays_in_the_tenant_and_drops_a_client_that_fell_behind() {
        let clients = ClientConnections::default();
        let (ours, theirs) = (TenantId::from("default"), TenantId::from("acme"));
        let mut one = clients.register(ours.clone(), true);
        let mut two = clients.register(ours.clone(), true);
        let mut other = clients.register(theirs, true);

        clients.deliver(&ours, None, "all");
        clients.deliver(&ours, Some(&two.id), "two");
        clients.deliver(&ours, Some(&other.id), "not across tenants");
        assert_eq!(one.queue.recv().await.as_deref(), Some("all"));
        assert_eq!(two.queue.recv().await.as_deref(), Some("all"));
        assert_eq!(two.queue.recv().await.as_deref(), Some("two"));
        assert!(one.queue.try_recv().is_err());
        assert!(other.queue.try_recv().is_err());

        for _ in 0..=CLIENT_QUEUE {
            clients.deliver(&ours, Some(&one.id), "flood");
        }
        assert_eq!(clients.len(), 2);
        let mut read = 0;
        while one.queue.recv().await.is_some() {
            read += 1;
        }
        assert_eq!(read, CLIENT_QUEUE);
        drop((one, two, other));
        assert!(clients.is_empty());
    }

    #[tokio::test]
    async fn native_deliveries_reach_native_clients_only() {
        let clients = ClientConnections::default();
        let tenant = TenantId::from("default");
        let mut native = clients.register(tenant.clone(), true);
        let mut browser = clients.register(tenant.clone(), false);
        clients.deliver_native(&tenant, "sign");
        assert_eq!(native.queue.recv().await.as_deref(), Some("sign"));
        assert!(browser.queue.try_recv().is_err());
        assert!(clients.is_native(&native.id));
        assert!(!clients.is_native(&browser.id));
        assert!(!clients.is_native(&ClientId::from("cl-gone")));
    }

    #[tokio::test]
    async fn task_changes_reach_subscribed_clients_of_the_tenant() {
        let clients = ClientConnections::default();
        let (ours, theirs) = (TenantId::from("default"), TenantId::from("acme"));
        let mut subscribed = clients.register(ours.clone(), true);
        let mut other = clients.register(ours.clone(), true);
        let mut foreign = clients.register(theirs, true);
        clients.subscribe_tasks(&subscribed.id);
        clients.subscribe_tasks(&foreign.id);

        clients.deliver_tasks(&ours, "changed");
        assert_eq!(subscribed.queue.recv().await.as_deref(), Some("changed"));
        assert!(other.queue.try_recv().is_err());
        assert!(foreign.queue.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_request_stays_pending_until_the_connection_ends() {
        let daemons = DaemonConnections::default();
        let (daemon, tenant) = (DaemonId::generate(), TenantId::from("default"));
        let key = (ClientId::from("cl-1"), Id::Number(1));
        let routing = Routing::new(tenant.clone(), "thread/read");
        let awaiting = || Some((key.clone(), routing.clone()));
        assert_eq!(
            daemons
                .send_within(&tenant, daemon, awaiting(), "x".into())
                .await,
            Err(NotConnected)
        );

        let registration = daemons.register(daemon, tenant.clone());
        let acme = TenantId::from("acme");
        assert_eq!(
            daemons.send_within(&acme, daemon, None, "x".into()).await,
            Err(NotConnected)
        );
        daemons
            .send_within(&tenant, daemon, awaiting(), "x".into())
            .await
            .unwrap();
        assert_eq!(lock(&registration.pending).get(&key), Some(&routing));
    }
}
