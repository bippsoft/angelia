//! The agent sessions the daemon hosts, under ADR 0070.
//!
//! The thread of a task is named by the task id under ADR 0068. The first
//! `turn/start` of a task names its agent, and [`Sessions`] makes the
//! [`Adapter`] of that agent with a [`Recorder`] for the thread. Later turns
//! of the task go to the same adapter, whatever agent they name.
//!
//! An adapter reports what the agent does only through its [`Recorder`].
//! Each call updates the thread the daemon keeps, which `thread/read`
//! returns, and sends the matching notification to every client of the
//! tenant under `routing.thread`. The recorder also sends `approval/request`
//! and `ask/request` and waits for the first answer with a result, which
//! `rpc::answer` hands to [`Sessions::respond_from`]. An error answer from a
//! client, such as the method not found of a client without a handler, is
//! logged and leaves the request waiting, under ADR 0089. A request whose
//! future is dropped is withdrawn, and a later answer to it is ignored.
//! Each new connection to the coordinator sends every waiting request again
//! to every client, and a client that reads a thread with `thread/read`
//! receives each waiting request of that thread again, under the same id.
//! The recorder sends the `rule/match` and `approval/report` of ADR 0081 to
//! the coordinator the same way, and nothing sends a `rule/match` again.
//!
//! The threads live in the daemon's memory. A daemon that restarts reads an
//! empty thread for every task, while the agent's own session survives and
//! the next turn resumes it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use angelia_protocol::method::{
    ItemDelta, ItemDeltaParams, ItemNotification, ItemStarted, ItemUpdated, NotificationMethod,
    RequestMethod, TurnCompleted, TurnNotification, TurnStartParams, TurnStartResult, TurnStarted,
};
use angelia_protocol::session::{Item, ItemContent, ItemId, Thread, Turn, TurnId};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{
    ClientId, Envelope, ErrorObject, Id, Message, Outcome, Response, Routing, TenantId, error_code,
};
use tokio::sync::{broadcast, oneshot};

use crate::agent::{Supervisor, claude, codex};
use crate::environment::ResolvedEnvironment;

/// What an adapter of one agent does for the turns of one task.
#[async_trait::async_trait]
pub trait Adapter: Send + Sync {
    /// Sends the prompt of `params` to the agent as a new turn with the
    /// model, thinking level and mode it names, and returns the turn once it
    /// has started. The adapter records the user message, the turn and its
    /// items through its [`Recorder`].
    async fn turn(
        &self,
        context: TurnContext,
        params: TurnStartParams,
    ) -> Result<TurnId, ErrorObject>;

    /// Asks the agent to stop `turn`. `turn/completed` follows through the
    /// recorder.
    async fn interrupt(&self, turn: &TurnId) -> Result<(), ErrorObject>;
}

/// Where a turn runs, read again for each turn, so an agent that starts
/// again runs with the environment resolved last.
#[derive(Clone, Debug)]
pub struct TurnContext {
    pub workspace: Workspace,
    pub environment: ResolvedEnvironment,
}

/// The thread of one task as an adapter writes it.
#[derive(Clone)]
pub struct Recorder {
    task: TaskId,
    tenant: TenantId,
    link: Arc<Link>,
    thread: Arc<Mutex<Thread>>,
    ids: Arc<AtomicU64>,
}

/// What every recorder shares, which is the way out to the clients and the
/// requests that wait for an answer.
struct Link {
    notices: broadcast::Sender<String>,
    pending: Mutex<HashMap<String, Pending>>,
    next: AtomicU64,
}

/// A request that waits for its first answer, with the envelope that sent
/// it and its place in the order of requests. A request to the coordinator
/// keeps no envelope, so it is never sent again, and its error answer
/// counts as its answer.
struct Pending {
    kind: &'static str,
    order: u64,
    sent: Option<Envelope>,
    answer: oneshot::Sender<(Response, Option<ClientId>)>,
}

/// A client's answer to a request, with the request's id and the client
/// connection the coordinator named in `routing.client`.
#[derive(Debug)]
pub struct Answered<T> {
    pub result: T,
    pub request: Id,
    pub client: Option<ClientId>,
}

impl Link {
    fn pending(&self) -> MutexGuard<'_, HashMap<String, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends each waiting request to the clients that `select` keeps, in
    /// the order the requests were made. `select` returns the envelope to
    /// send, or `None` to leave a request out.
    fn send_waiting(&self, select: impl Fn(&Envelope) -> Option<Envelope>) {
        let mut waiting: Vec<(u64, Envelope)> = self
            .pending()
            .values()
            .filter_map(|pending| Some((pending.order, select(pending.sent.as_ref()?)?)))
            .collect();
        waiting.sort_by_key(|(order, _)| *order);
        for (_, envelope) in waiting {
            if let Ok(text) = serde_json::to_string(&envelope) {
                let _ = self.notices.send(text);
            }
        }
    }
}

impl Pending {
    /// Whether `response` from `client` answers this request. Only a result
    /// answers a request to the clients, so a client that cannot handle the
    /// request never answers for the user. Its error is logged.
    fn answers(&self, id: &str, response: &Response, client: Option<&ClientId>) -> bool {
        match &response.outcome {
            Outcome::Error(error) if self.sent.is_some() => {
                let client = client.map_or_else(
                    || "a client".to_owned(),
                    |client| format!("client {}", client.as_str()),
                );
                eprintln!(
                    "Kept `{}` {id} waiting, since {client} answered it with error {}: {}.",
                    self.kind, error.code, error.message
                );
                false
            }
            _ => true,
        }
    }
}

/// Removes a request from the pending ones when its future ends, answered
/// or not.
struct Withdraw<'a> {
    link: &'a Link,
    id: String,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        self.link.pending().remove(&self.id);
    }
}

impl Recorder {
    /// The task, whose id is also the thread id.
    pub fn task(&self) -> &TaskId {
        &self.task
    }

    /// A new turn id, unique within the thread.
    pub fn turn_id(&self) -> TurnId {
        format!("tu-{}", self.ids.fetch_add(1, Ordering::Relaxed)).into()
    }

    /// A new item id, unique within the thread.
    pub fn item_id(&self) -> ItemId {
        format!("it-{}", self.ids.fetch_add(1, Ordering::Relaxed)).into()
    }

    /// The thread as it stands.
    pub fn thread(&self) -> Thread {
        self.lock().clone()
    }

    /// Records a new turn and sends `turn/started`.
    pub fn turn_started(&self, turn: &Turn) {
        let turn = Turn {
            items: Vec::new(),
            ..turn.clone()
        };
        {
            let mut thread = self.lock();
            current(&mut thread, &turn);
            thread.turns.push(turn.clone());
        }
        self.notify::<TurnStarted>(&TurnNotification { turn });
    }

    /// Records the end of a turn, keeping its items, and sends
    /// `turn/completed`.
    pub fn turn_completed(&self, turn: &Turn) {
        let turn = Turn {
            items: Vec::new(),
            ..turn.clone()
        };
        {
            let mut thread = self.lock();
            current(&mut thread, &turn);
            if let Some(stored) = thread.turns.iter_mut().find(|stored| stored.id == turn.id) {
                let items = std::mem::take(&mut stored.items);
                *stored = Turn {
                    items,
                    ..turn.clone()
                };
            }
        }
        self.notify::<TurnCompleted>(&TurnNotification { turn });
    }

    /// Records a new item of `turn` and sends `item/started`.
    pub fn item_started(&self, turn: &TurnId, item: &Item) {
        self.store(turn, item);
        self.notify::<ItemStarted>(&ItemNotification {
            turn: turn.clone(),
            item: item.clone(),
        });
    }

    /// Replaces an item of `turn` and sends `item/updated`.
    pub fn item_updated(&self, turn: &TurnId, item: &Item) {
        self.store(turn, item);
        self.notify::<ItemUpdated>(&ItemNotification {
            turn: turn.clone(),
            item: item.clone(),
        });
    }

    /// Appends `text` to the text of a message or thinking item, or to the
    /// output of a tool call, and sends `item/delta`.
    pub fn item_delta(&self, turn: &TurnId, item: &ItemId, text: &str) {
        {
            let mut thread = self.lock();
            let stored = thread
                .turns
                .iter_mut()
                .filter(|stored| stored.id == *turn)
                .flat_map(|stored| stored.items.iter_mut())
                .find(|stored| stored.id == *item);
            if let Some(stored) = stored {
                match &mut stored.content {
                    ItemContent::AgentMessage { text: grown }
                    | ItemContent::Thinking { text: grown } => grown.push_str(text),
                    ItemContent::ToolCall(call) => {
                        call.output.get_or_insert_with(String::new).push_str(text);
                    }
                    _ => {}
                }
            }
        }
        self.notify::<ItemDelta>(&ItemDeltaParams {
            turn: turn.clone(),
            item: item.clone(),
            text: text.to_owned(),
        });
    }

    /// Sends a request of `M` to every client of the tenant and waits for
    /// the first answer with a result. Dropping the future withdraws the
    /// request.
    pub async fn request<M: RequestMethod>(
        &self,
        params: &M::Params,
    ) -> Result<M::Result, ErrorObject> {
        Ok(self.answered::<M>(params).await?.result)
    }

    /// Sends a request of `M` to every client of the tenant as
    /// [`request`](Self::request) does, and returns the answer with the
    /// request's id and the client that sent it.
    pub async fn answered<M: RequestMethod>(
        &self,
        params: &M::Params,
    ) -> Result<Answered<M::Result>, ErrorObject> {
        self.send::<M>(params, true).await
    }

    /// Sends a request of `M` to the coordinator and waits for its answer.
    /// With no connection open it fails at once, and a connection that ends
    /// first leaves it waiting until the caller gives up, since no new
    /// connection sends it again.
    pub async fn coordinator<M: RequestMethod>(
        &self,
        params: &M::Params,
    ) -> Result<M::Result, ErrorObject> {
        Ok(self.send::<M>(params, false).await?.result)
    }

    /// Sends the notification `N` under the thread, which a method of the
    /// coordinator receives.
    pub fn report<N: NotificationMethod>(&self, params: &N::Params) {
        self.notify::<N>(params);
    }

    async fn send<M: RequestMethod>(
        &self,
        params: &M::Params,
        again: bool,
    ) -> Result<Answered<M::Result>, ErrorObject> {
        let internal = |error: serde_json::Error| {
            ErrorObject::new(error_code::INTERNAL_ERROR, error.to_string())
        };
        let order = self.link.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("da-{order}");
        let request = M::request(id.clone(), params).map_err(internal)?;
        let routing = Routing {
            request: Some(Id::from(id.clone())),
            ..self.routing(M::NAME)
        };
        let envelope = Envelope::new(routing, &Message::Request(request)).map_err(internal)?;
        let text = serde_json::to_string(&envelope).map_err(internal)?;
        let (sender, answer) = oneshot::channel();
        self.link.pending().insert(
            id.clone(),
            Pending {
                kind: M::NAME,
                order,
                sent: again.then_some(envelope),
                answer: sender,
            },
        );
        let _withdraw = Withdraw {
            link: &self.link,
            id: id.clone(),
        };
        // With no connection open a request to the clients waits, and each
        // new connection sends it again.
        if self.link.notices.send(text).is_err() && !again {
            return Err(ErrorObject::new(
                error_code::DAEMON_UNAVAILABLE,
                "no connection to the coordinator is open",
            ));
        }
        let (response, client) = answer.await.map_err(|_| {
            ErrorObject::new(error_code::INTERNAL_ERROR, "the request was withdrawn")
        })?;
        let result = match response.outcome {
            Outcome::Result(result) => serde_json::from_value(result)
                .map_err(|error| ErrorObject::new(error_code::INVALID_PARAMS, error.to_string())),
            Outcome::Error(error) => Err(error),
        }?;
        Ok(Answered {
            result,
            request: Id::from(id),
            client,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Thread> {
        self.thread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn store(&self, turn: &TurnId, item: &Item) {
        let mut thread = self.lock();
        let Some(stored) = thread.turns.iter_mut().find(|stored| stored.id == *turn) else {
            return;
        };
        match stored.items.iter_mut().find(|stored| stored.id == item.id) {
            Some(stored) => *stored = item.clone(),
            None => stored.items.push(item.clone()),
        }
    }

    fn routing(&self, kind: &str) -> Routing {
        Routing {
            thread: Some(self.task.as_str().into()),
            ..Routing::new(self.tenant.clone(), kind)
        }
    }

    fn notify<M: NotificationMethod>(&self, params: &M::Params) {
        let text = M::notification(params)
            .ok()
            .and_then(|notification| {
                Envelope::new(self.routing(M::NAME), &Message::Notification(notification)).ok()
            })
            .and_then(|envelope| serde_json::to_string(&envelope).ok());
        if let Some(text) = text {
            // No receiver means no connection is open, and a client that
            // connects later reads the thread with `thread/read`.
            let _ = self.link.notices.send(text);
        }
    }
}

/// Takes the model, thinking level and mode `turn` names as the ones the
/// thread's next turn runs with, so `thread/read` shows the task's current
/// choice.
fn current(thread: &mut Thread, turn: &Turn) {
    if turn.model.is_some() {
        thread.model.clone_from(&turn.model);
    }
    if turn.thinking.is_some() {
        thread.thinking.clone_from(&turn.thinking);
    }
    if turn.mode.is_some() {
        thread.mode = turn.mode;
    }
}

/// The session of each task and the environment resolved for it.
pub struct Sessions {
    supervisor: Supervisor,
    claude: claude::Options,
    link: Arc<Link>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<TaskId, Session>,
    environments: HashMap<TaskId, ResolvedEnvironment>,
}

struct Session {
    recorder: Recorder,
    adapter: Arc<dyn Adapter>,
}

impl Sessions {
    /// Sessions whose agents `supervisor` starts and whose messages go out
    /// through `notices`.
    pub fn new(
        supervisor: Supervisor,
        claude: claude::Options,
        notices: broadcast::Sender<String>,
    ) -> Self {
        Self {
            supervisor,
            claude,
            link: Arc::new(Link {
                notices,
                pending: Mutex::default(),
                next: AtomicU64::new(1),
            }),
            inner: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A recorder of an empty thread of `task`, which no session holds, so
    /// a test can send requests without an agent.
    #[cfg(test)]
    pub fn recorder(&self, tenant: &TenantId, task: &TaskId) -> Recorder {
        Recorder {
            task: task.clone(),
            tenant: tenant.clone(),
            link: Arc::clone(&self.link),
            thread: Arc::new(Mutex::new(Thread {
                id: task.as_str().into(),
                model: None,
                thinking: None,
                mode: None,
                turns: Vec::new(),
            })),
            ids: Arc::new(AtomicU64::new(1)),
        }
    }

    /// The thread of `task`, which has no turns before its first one.
    pub fn read(&self, task: &TaskId) -> Thread {
        self.lock()
            .sessions
            .get(task)
            .map(|session| session.recorder.thread())
            .unwrap_or_else(|| Thread {
                id: task.as_str().into(),
                model: None,
                thinking: None,
                mode: None,
                turns: Vec::new(),
            })
    }

    /// Keeps the environment `environment/resolve` resolved for `task`,
    /// which its next turn runs in.
    pub fn resolved(&self, task: &TaskId, environment: ResolvedEnvironment) {
        self.lock().environments.insert(task.clone(), environment);
    }

    /// The environment resolved last for `task`.
    pub fn environment(&self, task: &TaskId) -> Option<ResolvedEnvironment> {
        self.lock().environments.get(task).cloned()
    }

    /// Starts a turn of `task` in `tenant`. The first turn makes the session
    /// of the agent it names.
    pub async fn turn(
        &self,
        tenant: &TenantId,
        task: &TaskId,
        params: TurnStartParams,
        context: TurnContext,
    ) -> Result<TurnStartResult, ErrorObject> {
        let adapter = {
            let mut inner = self.lock();
            match inner.sessions.get(task) {
                Some(session) => Arc::clone(&session.adapter),
                None => {
                    let agent = params.agent.as_deref().ok_or_else(|| {
                        ErrorObject::new(
                            error_code::INVALID_PARAMS,
                            format!("the first turn of task {task} names no `agent`"),
                        )
                    })?;
                    let recorder = Recorder {
                        task: task.clone(),
                        tenant: tenant.clone(),
                        link: Arc::clone(&self.link),
                        thread: Arc::new(Mutex::new(Thread {
                            id: task.as_str().into(),
                            model: None,
                            thinking: None,
                            mode: None,
                            turns: Vec::new(),
                        })),
                        ids: Arc::new(AtomicU64::new(1)),
                    };
                    let adapter = match agent {
                        "claude" => claude::adapter(
                            self.supervisor.clone(),
                            recorder.clone(),
                            self.claude.clone(),
                        ),
                        "codex" => codex::adapter(self.supervisor.clone(), recorder.clone()),
                        other => {
                            return Err(ErrorObject::new(
                                error_code::AGENT_REFUSED,
                                format!("this daemon runs no agent named `{other}`"),
                            ));
                        }
                    };
                    inner.sessions.insert(
                        task.clone(),
                        Session {
                            recorder,
                            adapter: Arc::clone(&adapter),
                        },
                    );
                    adapter
                }
            }
        };
        let turn = adapter.turn(context, params).await?;
        Ok(TurnStartResult { turn })
    }

    /// Asks the agent of `task` to stop `turn`.
    pub async fn interrupt(&self, task: &TaskId, turn: &TurnId) -> Result<(), ErrorObject> {
        let adapter = self
            .lock()
            .sessions
            .get(task)
            .map(|session| Arc::clone(&session.adapter))
            .ok_or_else(|| {
                ErrorObject::new(
                    error_code::AGENT_REFUSED,
                    format!("task {task} has no session on this daemon"),
                )
            })?;
        adapter.interrupt(turn).await
    }

    /// Hands a client's answer to the request it answers. An answer to no
    /// pending request, such as a second answer, is ignored, and so is an
    /// error answer to a request to the clients.
    #[cfg(test)]
    pub fn respond(&self, response: Response) {
        let Some(Id::String(id)) = &response.id else {
            return;
        };
        let mut pending = self.link.pending();
        let fits = pending
            .get(id)
            .is_some_and(|waiting| waiting.answers(id, &response, None));
        if fits && let Some(waiting) = pending.remove(id) {
            let _ = waiting.answer.send((response, None));
        }
    }

    /// Hands an answer that arrived under `routing` to the request it
    /// answers. The answer counts only under the kind of that request, and
    /// an answer to a request to the coordinator only when it names no
    /// client, so a client cannot answer for the coordinator. An error
    /// answer to a request to the clients is logged and leaves the request
    /// waiting for another client.
    pub fn respond_from(&self, routing: &Routing, response: Response) {
        let Some(Id::String(id)) = &response.id else {
            return;
        };
        let mut pending = self.link.pending();
        let fits = pending.get(id).is_some_and(|waiting| {
            waiting.kind == routing.kind
                && (waiting.sent.is_some() || routing.client.is_none())
                && waiting.answers(id, &response, routing.client.as_ref())
        });
        if fits && let Some(waiting) = pending.remove(id) {
            let _ = waiting.answer.send((response, routing.client.clone()));
        }
    }

    /// Sends every request that waits for an answer again to every client,
    /// as the daemon does on each new connection, so a client that
    /// connected while the daemon was away can answer it.
    pub fn send_again(&self) {
        self.link.send_waiting(|envelope| Some(envelope.clone()));
    }

    /// Sends each request of `task` that waits for an answer again to the
    /// client connection `client` alone, under the same id, as the daemon
    /// does when that client reads the thread. A client that connects or
    /// opens the task after the request went out can then answer it, and
    /// its answer counts as an answer to the request sent at once.
    pub fn send_waiting_to(&self, task: &TaskId, client: &ClientId) {
        self.link.send_waiting(|envelope| {
            (envelope.routing.thread.as_ref()?.as_str() == task.as_str()).then(|| Envelope {
                routing: Routing {
                    client: Some(client.clone()),
                    ..envelope.routing.clone()
                },
                ..envelope.clone()
            })
        });
    }

    /// Forgets the session and the environment of an archived task, whose
    /// agent the supervisor has stopped.
    pub fn archived(&self, task: &TaskId) {
        let mut inner = self.lock();
        inner.sessions.remove(task);
        inner.environments.remove(task);
    }
}

#[cfg(test)]
mod tests;
