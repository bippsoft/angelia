//! The task methods of ADR 0054, which the coordinator answers from storage.
//!
//! `task/create`, `task/list` and `task/update` arrive as an [`rpc::Call`]
//! once the tenant check passed. After each create and each stored update the
//! coordinator sends `task/changed` with the whole task to every client of
//! the tenant that called `task/list` with `subscribe`. A client that sees a
//! task twice keeps the higher revision, since a change and a listing can
//! cross on the way.

use std::time::{SystemTime, UNIX_EPOCH};

use angelia_protocol::method::{
    NotificationMethod as _, RequestMethod as _, TaskChangedNotice, TaskCreate, TaskList,
    TaskUpdate,
};
use angelia_protocol::task::{
    Task, TaskChanged, TaskCreateParams, TaskListParams, TaskListResult, TaskTransitionRefused,
    TaskUpdateParams,
};
use angelia_protocol::{
    ClientId, Envelope, ErrorObject, Message, Response, Routing, TenantId, error_code,
};
use serde_json::Value;

use super::{Server, rpc};
use crate::daemons::{Permission, authorize};
use crate::storage::{self, NewTask, StorageError, TaskChange, UpdateOutcome, User};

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
    let change = TaskChange {
        state: params.state,
        workspace: params.workspace.as_deref(),
    };
    let outcome = server
        .storage
        .update_task(tenant.as_str(), id, &change, SystemTime::now())
        .await
        .map_err(|error| internal(&error))?;
    match outcome {
        UpdateOutcome::Updated(task) => changed(server, tenant, task),
        UpdateOutcome::Refused { task, to } => {
            let mut error = ErrorObject::new(
                error_code::TASK_TRANSITION_REFUSED,
                format!(
                    "a task in `{}` cannot move to `{}`",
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
