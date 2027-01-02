//! The task methods of ADR 0054, which the coordinator answers from storage,
//! and the task reports of ADR 0065 between the coordinator and a daemon.
//!
//! `task/create`, `task/list` and `task/update` arrive as an [`rpc::Call`]
//! once the tenant check passed. After each create and each stored update the
//! coordinator sends `task/changed` with the whole task to every client of
//! the tenant that called `task/list` with `subscribe`. A client that sees a
//! task twice keeps the higher revision, since a change and a listing can
//! cross on the way.
//!
//! A client's `task/update` moves a task from `created` to `preparing`,
//! records its workspace, or archives it. Every other move reports what the
//! task's daemon did, so the coordinator refuses it from a client with
//! `TASK_TRANSITION_REFUSED` and takes it only from the daemon's
//! `task/report`, under [`storage::may_move`].
//!
//! A daemon sends `task/report` for its own tasks, and the coordinator
//! stores the state it names when the transition table allows the move. A
//! report of the stored state changes nothing, so a daemon can repeat its
//! reports after a reconnect. A report of `landed` carries the landing,
//! which the coordinator writes as a `landed` audit event in the
//! transaction of the move. A report of `review` with a stop under ADR 0085
//! moves a task in `landing` back to `review` and keeps the stop on it, or
//! keeps the stop on a task already in `review`, and the next move to
//! `landing` clears it. A report for a task of another daemon or tenant is
//! dropped. When a task is
//! archived, by a client or before a daemon's report arrives, the
//! coordinator sends `task/archived` to the task's daemon, which stops its
//! agent. A daemon that is not connected then learns of the archive when it
//! reports the task again after it reconnects.

use std::time::{SystemTime, UNIX_EPOCH};

use angelia_protocol::agent::{TaskArchived, TaskReport};
use angelia_protocol::method::{
    NotificationMethod as _, RequestMethod as _, TaskArchivedNotice, TaskChangedNotice, TaskCreate,
    TaskList, TaskReportNotice, TaskUpdate,
};
use angelia_protocol::task::{
    Task, TaskChanged, TaskCreateParams, TaskListParams, TaskListResult, TaskState,
    TaskTransitionRefused, TaskUpdateParams,
};
use angelia_protocol::{
    ClientId, DaemonId, Envelope, ErrorObject, Message, Response, Routing, TenantId, error_code,
};
use serde_json::Value;

use super::{Server, rpc};
use crate::daemons::{Permission, authorize};
use crate::storage::{
    self, AuditLanding, Mover, NewTask, StorageError, TaskChange, UpdateOutcome, User,
};

/// Whether `method` is a task method this module answers.
pub(super) fn handles(method: &str) -> bool {
    matches!(method, TaskCreate::NAME | TaskList::NAME | TaskUpdate::NAME)
}

/// Runs a task request from the client `client` of `user` and returns the answer.
pub(super) async fn call(
    server: &Server,
    client: &ClientId,
    user: &User,
    call: rpc::Call,
) -> Option<Envelope> {
    let rpc::Call {
        routing,
        request,
        span,
    } = call;
    let tenant = &routing.tenant;
    let result = if authorize(user, Permission::ManageTasks) {
        match request.method.as_str() {
            TaskCreate::NAME => create(server, user, tenant, request.params).await,
            TaskList::NAME => list(server, client, tenant, request.params).await,
            TaskUpdate::NAME => update(server, tenant, request.params).await,
            method => Err(ErrorObject::new(
                error_code::METHOD_NOT_FOUND,
                format!("the method `{method}` is not available on this coordinator"),
            )),
        }
    } else {
        Err(ErrorObject::new(
            error_code::INVALID_REQUEST,
            "this session may not manage tasks",
        ))
    };
    let response = match result {
        Ok(result) => Response::result(request.id, result),
        Err(error) => Response::error(Some(request.id), error),
    };
    rpc::reply_envelope(routing, response, Some(&span))
}

async fn create(
    server: &Server,
    user: &User,
    tenant: &TenantId,
    params: Option<angelia_protocol::Params>,
) -> Result<Value, ErrorObject> {
    let params: TaskCreateParams = rpc::params(params)?;
    if params.repository.is_empty() || params.agent.is_empty() {
        return Err(invalid("the repository and the agent must not be empty"));
    }
    let daemon = storage::DaemonId::parse(params.daemon.as_str()).ok_or_else(no_daemon)?;
    let task = server
        .storage
        .create_task(&NewTask {
            tenant: tenant.as_str(),
            daemon,
            repository: &params.repository,
            agent: &params.agent,
            created_by: user.id,
            now: SystemTime::now(),
        })
        .await
        .map_err(|error| match error {
            StorageError::UnknownDaemon => no_daemon(),
            error => internal(&error),
        })?;
    changed(server, tenant, task)
}

async fn list(
    server: &Server,
    client: &ClientId,
    tenant: &TenantId,
    params: Option<angelia_protocol::Params>,
) -> Result<Value, ErrorObject> {
    let params: TaskListParams = rpc::params(params)?;
    // Subscribing before reading means a change after the read is pushed.
    if params.subscribe {
        server.client_connections.subscribe_tasks(client);
    }
    let tasks = server
        .storage
        .tasks(tenant.as_str())
        .await
        .map_err(|error| internal(&error))?;
    let result = TaskListResult {
        tasks: tasks.into_iter().map(wire).collect(),
    };
    serde_json::to_value(result).map_err(|error| internal(&error))
}

async fn update(
    server: &Server,
    tenant: &TenantId,
    params: Option<angelia_protocol::Params>,
) -> Result<Value, ErrorObject> {
    let params: TaskUpdateParams = rpc::params(params)?;
    if params.state.is_none() && params.workspace.is_none() {
        return Err(invalid("`task/update` names a state, a workspace or both"));
    }
    if params.workspace.as_deref() == Some("") {
        return Err(invalid("the workspace must not be empty"));
    }
    let id = storage::TaskId::parse(params.task.as_str()).ok_or_else(not_found)?;
    // Storage refuses every move of a client but the start of the
    // preparation and an archive, the move to `landed` included.
    let change = TaskChange {
        by: Mover::Client,
        state: params.state,
        workspace: params.workspace.as_deref(),
        landing: None,
        stopped: None,
    };
    let outcome = server
        .storage
        .update_task(tenant.as_str(), id, &change, SystemTime::now())
        .await
        .map_err(|error| internal(&error))?;
    match outcome {
        UpdateOutcome::Updated(task) => {
            if task.state == TaskState::Archived {
                archived(server, &task).await;
            }
            changed(server, tenant, task)
        }
        UpdateOutcome::Refused { task, to } => {
            let mut error = ErrorObject::new(
                error_code::TASK_TRANSITION_REFUSED,
                format!(
                    "a client cannot move a task in `{}` to `{}`",
                    task.state.as_str(),
                    to.as_str()
                ),
            );
            let data = TaskTransitionRefused {
                from: task.state,
                to,
            };
            error.data = serde_json::to_value(data).ok();
            Err(error)
        }
        UpdateOutcome::Unknown => Err(not_found()),
    }
}

/// Takes `task/report` from the daemon `daemon` of `tenant`. A report that
/// does not decode or names a task of another daemon is dropped, since a
/// notification has no answer.
pub(super) async fn report(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    envelope: &Envelope,
) {
    let params = match envelope.frame() {
        Ok(Message::Notification(notification))
            if notification.method == TaskReportNotice::NAME =>
        {
            notification.params
        }
        _ => {
            tracing::warn!("dropped a task report that is not a `task/report` notification");
            return;
        }
    };
    let report: TaskReport = match rpc::params(params) {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(message = %error.message, "dropped a task report that does not decode");
            return;
        }
    };
    let Some(id) = storage::TaskId::parse(report.task.as_str()) else {
        tracing::warn!(task = %report.task, "dropped a report for a task id that is not one");
        return;
    };
    let task = match server.storage.task(tenant.as_str(), id).await {
        Ok(Some(task)) if task.daemon.to_string() == daemon.as_str() => task,
        Ok(_) => {
            tracing::warn!(task = %id, "dropped a report for a task this daemon does not hold");
            return;
        }
        Err(error) => {
            tracing::error!(%error, "cannot read the task of a report");
            return;
        }
    };
    if task.state == TaskState::Archived {
        archived(server, &task).await;
        return;
    }
    // A stop counts only on a report of `review`. It ends the landing of a
    // task in `landing`, and it is kept on a task in `review`, whose signer
    // declined or whose answer was rejected.
    // Storage refuses an empty message, so the code stands in for one.
    let stopped = (report.stopped)
        .filter(|_| report.state == TaskState::Review)
        .map(|mut stopped| {
            if stopped.message.trim().is_empty() {
                stopped.message = stopped.code.as_str().to_owned();
            }
            stopped
        });
    let state = match (&stopped, task.state) {
        (Some(_), TaskState::Review) => None,
        (Some(_), TaskState::Landing) => Some(TaskState::Review),
        (Some(_), from) => {
            tracing::info!(
                task = %id,
                from = from.as_str(),
                "dropped the stop of a landing for a task that is neither landing nor in review",
            );
            return;
        }
        (None, from) if from == report.state => return,
        (None, _) => Some(report.state),
    };
    // Only a report of `landed` records a landing, and it needs one.
    let landing = report
        .landed
        .filter(|_| report.state == TaskState::Landed)
        .map(|landed| AuditLanding {
            repository: landed.repository.as_str().to_owned(),
            target: landed.target,
            commit: landed.commit,
            signer: landed.signer,
        });
    let change = TaskChange {
        by: Mover::Daemon,
        state,
        workspace: None,
        landing: landing.as_ref(),
        stopped: stopped.as_ref(),
    };
    match server
        .storage
        .update_task(tenant.as_str(), id, &change, SystemTime::now())
        .await
    {
        Ok(UpdateOutcome::Updated(task)) => {
            tracing::info!(task = %id, state = task.state.as_str(), "stored a task report");
            let _ = changed(server, tenant, task);
        }
        Ok(UpdateOutcome::Refused { task, .. }) if task.state == TaskState::Archived => {
            archived(server, &task).await;
        }
        Ok(UpdateOutcome::Refused { task, to }) => tracing::info!(
            task = %id,
            from = task.state.as_str(),
            to = to.as_str(),
            "refused a task report the transition table does not allow",
        ),
        Ok(UpdateOutcome::Unknown) => {}
        Err(StorageError::InvalidLanding) => {
            tracing::warn!(
                task = %id,
                "dropped a report of `landed` without its landing, or a stop for a task that left `review`",
            );
        }
        Err(error) => tracing::error!(%error, "cannot store a task report"),
    }
}

/// Sends `task/archived` to the daemon of `task` when it is connected to
/// this replica.
async fn archived(server: &Server, task: &storage::Task) {
    let params = TaskArchived {
        task: task.id.to_string().as_str().into(),
    };
    let Ok(notice) = TaskArchivedNotice::notification(&params) else {
        return;
    };
    let routing = Routing {
        daemon: Some(task.daemon.to_string().into()),
        ..Routing::new(task.tenant.as_str().into(), TaskArchivedNotice::NAME)
    };
    let Some(text) = rpc::envelope(routing, &Message::Notification(notice))
        .and_then(|envelope| serde_json::to_string(&envelope).ok())
    else {
        return;
    };
    if server
        .daemon_connections
        .send(task.daemon, text)
        .await
        .is_err()
    {
        tracing::debug!(daemon = %task.daemon, task = %task.id, "the daemon of an archived task is not connected");
    }
}

/// Sends `task/changed` for `task` to the tenant's subscribers and returns
/// the task as the result.
fn changed(server: &Server, tenant: &TenantId, task: storage::Task) -> Result<Value, ErrorObject> {
    let task = wire(task);
    let result = serde_json::to_value(&task).map_err(|error| internal(&error))?;
    let notice =
        TaskChangedNotice::notification(&TaskChanged { task }).map_err(|error| internal(&error))?;
    let routing = Routing::new(tenant.clone(), TaskChangedNotice::NAME);
    if let Some(text) = rpc::envelope(routing, &Message::Notification(notice))
        .and_then(|envelope| serde_json::to_string(&envelope).ok())
    {
        server.client_connections.deliver_tasks(tenant, &text);
    }
    Ok(result)
}

/// A stored task as the protocol carries it.
fn wire(task: storage::Task) -> Task {
    Task {
        id: task.id.to_string().as_str().into(),
        daemon: task.daemon.to_string().as_str().into(),
        repository: task.repository,
        agent: task.agent,
        workspace: task.workspace,
        state: task.state,
        revision: task.revision,
        created_at: millis(task.created_at),
        updated_at: millis(task.updated_at),
        landing_stopped: task.landing_stopped,
    }
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    })
}

fn invalid(message: &str) -> ErrorObject {
    ErrorObject::new(error_code::INVALID_PARAMS, message)
}

fn no_daemon() -> ErrorObject {
    invalid("no enrolled daemon of this tenant that is not revoked has this id")
}

fn not_found() -> ErrorObject {
    ErrorObject::new(
        error_code::TASK_NOT_FOUND,
        "no task of this tenant has this id",
    )
}

fn internal(error: &dyn std::fmt::Display) -> ErrorObject {
    tracing::error!(%error, "a task request failed");
    ErrorObject::new(
        error_code::INTERNAL_ERROR,
        "the coordinator could not complete the request",
    )
}
