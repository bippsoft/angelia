//! The JSON-RPC methods of a session, the methods that register
//! repositories, make task workspaces, resolve their environments, report
//! their agents and keep their review comments on a daemon, the methods a
//! client calls on the coordinator itself, and the task methods between the
//! coordinator and a daemon.
//!
//! Each method is a marker type that names the method and its params and
//! result types, so a sender and a receiver agree on both from one place.
//! The method name is also `routing.kind` of the envelope under ADR 0008,
//! and each binding declares its [`Direction`], so a peer can tell the
//! methods it sends from the ones it receives. A test checks the bindings
//! against this table.
//!
//! | Method | Frame | Direction | Params | Result |
//! | --- | --- | --- | --- | --- |
//! | `thread/read` | request | client to daemon | [`ThreadReadParams`] | [`Thread`] |
//! | `turn/start` | request | client to daemon | [`TurnStartParams`] | [`TurnStartResult`] |
//! | `turn/interrupt` | request | client to daemon | [`TurnInterruptParams`] | `null` |
//! | `turn/started` | notification | daemon to client | [`TurnNotification`] | |
//! | `turn/completed` | notification | daemon to client | [`TurnNotification`] | |
//! | `item/started` | notification | daemon to client | [`ItemNotification`] | |
//! | `item/updated` | notification | daemon to client | [`ItemNotification`] | |
//! | `item/delta` | notification | daemon to client | [`ItemDeltaParams`] | |
//! | `approval/request` | request | daemon to client | [`ApprovalParams`] | [`ApprovalResponse`] |
//! | `ask/request` | request | daemon to client | [`AskParams`] | [`AskResponse`] |
//! | `account/session` | request | client to coordinator | [`AccountSessionParams`] | [`AccountSession`] |
//! | `repository/register` | request | client to daemon | [`RepositoryRegisterParams`] | [`Repository`] |
//! | `repository/list` | request | client to daemon | [`RepositoryListParams`] | [`RepositoryListResult`] |
//! | `task/create` | request | client to coordinator | [`TaskCreateParams`] | [`Task`] |
//! | `task/list` | request | client to coordinator | [`TaskListParams`] | [`TaskListResult`] |
//! | `task/update` | request | client to coordinator | [`TaskUpdateParams`] | [`Task`] |
//! | `task/changed` | notification | coordinator to client | [`TaskChanged`] | |
//! | `workspace/create` | request | client to daemon | [`WorkspaceCreateParams`] | [`Workspace`] |
//! | `workspace/remove` | request | client to daemon | [`WorkspaceRemoveParams`] | [`WorkspaceRemoveResult`] |
//! | `workspace/diff` | request | client to daemon | [`WorkspaceDiffParams`] | [`WorkspaceDiff`] |
//! | `environment/resolve` | request | client to daemon | [`EnvironmentResolveParams`] | [`Environment`] |
//! | `envrc/approve` | request | client to daemon | [`EnvrcApproveParams`] | `null` |
//! | `environment/status` | notification | daemon to client | [`EnvironmentStatus`] | |
//! | `environment/list` | request | client to daemon | [`EnvironmentListParams`] | [`EnvironmentListResult`] |
//! | `environment/changed` | notification | daemon to client | [`TaskEnvironment`] | |
//! | `agent/status` | notification | daemon to client | [`AgentStatus`] | |
//! | `task/report` | notification | daemon to coordinator | [`TaskReport`] | |
//! | `task/archived` | notification | coordinator to daemon | [`TaskArchived`] | |
//! | `landing/start` | request | client to daemon | [`LandingStartParams`] | [`SigningBinding`] |
//! | `signing/request` | request | daemon to client | [`SigningRequestParams`] | [`SigningResult`] |
//! | `signing/report` | notification | daemon to coordinator | [`SigningReport`] | |
//! | `review/read` | request | client to daemon | [`ReviewReadParams`] | [`Review`] |
//! | `review/save` | request | client to daemon | [`ReviewSaveParams`] | [`Review`] |
//! | `review/submit` | request | client to daemon | [`ReviewSubmitParams`] | [`ReviewSubmitResult`] |
//! | `rule/match` | request | daemon to coordinator | [`RuleMatchParams`] | [`RuleMatchResult`] |
//! | `approval/report` | notification | daemon to coordinator | [`ApprovalReport`] | |
//! | `rule/list` | request | client to coordinator | [`RuleListParams`] | [`RuleListResult`] |
//! | `rule/revoke` | request | client to coordinator | [`RuleRevokeParams`] | `null` |
//! | `harness/list` | request | client to daemon | [`HarnessListParams`] | [`HarnessListResult`] |
//! | `approval/declined` | notification | daemon to coordinator | [`ApprovalDeclined`] | |
//! | `landing/target` | request | client to daemon | [`LandingTargetParams`] | [`LandingTarget`] |

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::agent::{AgentStatus, TaskArchived, TaskReport};
use crate::approval::{
    ApprovalDeclined, ApprovalParams, ApprovalReport, ApprovalResponse, RuleListParams,
    RuleListResult, RuleMatchParams, RuleMatchResult, RuleRevokeParams,
};
use crate::ask::{AskParams, AskResponse};
use crate::environment::{
    Environment, EnvironmentListParams, EnvironmentListResult, EnvironmentResolveParams,
    EnvironmentStatus, EnvrcApproveParams, TaskEnvironment,
};
use crate::harness::{HarnessListParams, HarnessListResult};
use crate::repository::{
    Repository, RepositoryListParams, RepositoryListResult, RepositoryRegisterParams,
};
use crate::review::{
    Review, ReviewReadParams, ReviewSaveParams, ReviewSubmitParams, ReviewSubmitResult,
};
use crate::session::{Item, ItemId, Mode, Thread, Turn, TurnId};
use crate::signing::{
    LandingStartParams, LandingTarget, LandingTargetParams, SigningBinding, SigningReport,
    SigningRequestParams, SigningResult,
};
use crate::task::{
    Task, TaskChanged, TaskCreateParams, TaskListParams, TaskListResult, TaskUpdateParams,
};
use crate::workspace::{
    Workspace, WorkspaceCreateParams, WorkspaceDiff, WorkspaceDiffParams, WorkspaceRemoveParams,
    WorkspaceRemoveResult,
};
use crate::{Id, Notification, Params, Request, TenantId};

/// Which peer sends the request or notification of a method. For a
/// request, the response travels the other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// A client sends it and the daemon handles it.
    ClientToDaemon,
    /// The daemon sends it and every client on the thread receives it.
    DaemonToClient,
    /// A client sends it and the coordinator answers it without a daemon.
    ClientToCoordinator,
    /// The coordinator sends it to clients on its own account. The
    /// coordinator never passes one on from a daemon.
    CoordinatorToClient,
    /// A daemon sends it and the coordinator handles it. The coordinator
    /// never passes one on to a client.
    DaemonToCoordinator,
    /// The coordinator sends it to a daemon on its own account. The
    /// coordinator never passes one on from a client.
    CoordinatorToDaemon,
}

/// The direction of the method `name`, or `None` for a method this build
/// does not know. The coordinator routes on it, since it reads only the
/// routing kind of a message it passes on.
pub fn direction(name: &str) -> Option<Direction> {
    Some(match name {
        ThreadRead::NAME => ThreadRead::DIRECTION,
        TurnStart::NAME => TurnStart::DIRECTION,
        TurnInterrupt::NAME => TurnInterrupt::DIRECTION,
        TurnStarted::NAME => TurnStarted::DIRECTION,
        TurnCompleted::NAME => TurnCompleted::DIRECTION,
        ItemStarted::NAME => ItemStarted::DIRECTION,
        ItemUpdated::NAME => ItemUpdated::DIRECTION,
        ItemDelta::NAME => ItemDelta::DIRECTION,
        ApprovalRequest::NAME => ApprovalRequest::DIRECTION,
        AskRequest::NAME => AskRequest::DIRECTION,
        AccountSessionRead::NAME => AccountSessionRead::DIRECTION,
        RepositoryRegister::NAME => RepositoryRegister::DIRECTION,
        RepositoryList::NAME => RepositoryList::DIRECTION,
        TaskCreate::NAME => TaskCreate::DIRECTION,
        TaskList::NAME => TaskList::DIRECTION,
        TaskUpdate::NAME => TaskUpdate::DIRECTION,
        TaskChangedNotice::NAME => TaskChangedNotice::DIRECTION,
        WorkspaceCreate::NAME => WorkspaceCreate::DIRECTION,
        WorkspaceRemove::NAME => WorkspaceRemove::DIRECTION,
        WorkspaceDiffRead::NAME => WorkspaceDiffRead::DIRECTION,
        EnvironmentResolve::NAME => EnvironmentResolve::DIRECTION,
        EnvrcApprove::NAME => EnvrcApprove::DIRECTION,
        EnvironmentStatusNotice::NAME => EnvironmentStatusNotice::DIRECTION,
        EnvironmentList::NAME => EnvironmentList::DIRECTION,
        EnvironmentChanged::NAME => EnvironmentChanged::DIRECTION,
        AgentStatusNotice::NAME => AgentStatusNotice::DIRECTION,
        TaskReportNotice::NAME => TaskReportNotice::DIRECTION,
        TaskArchivedNotice::NAME => TaskArchivedNotice::DIRECTION,
        LandingStart::NAME => LandingStart::DIRECTION,
        SigningRequest::NAME => SigningRequest::DIRECTION,
        SigningReportNotice::NAME => SigningReportNotice::DIRECTION,
        ReviewRead::NAME => ReviewRead::DIRECTION,
        ReviewSave::NAME => ReviewSave::DIRECTION,
        ReviewSubmit::NAME => ReviewSubmit::DIRECTION,
        RuleMatch::NAME => RuleMatch::DIRECTION,
        ApprovalReportNotice::NAME => ApprovalReportNotice::DIRECTION,
        RuleList::NAME => RuleList::DIRECTION,
        RuleRevoke::NAME => RuleRevoke::DIRECTION,
        HarnessList::NAME => HarnessList::DIRECTION,
        ApprovalDeclinedNotice::NAME => ApprovalDeclinedNotice::DIRECTION,
        LandingTargetRead::NAME => LandingTargetRead::DIRECTION,
        _ => return None,
    })
}

/// A method called with a request, which expects a response.
pub trait RequestMethod {
    /// The method name, which is also the routing kind.
    const NAME: &'static str;
    /// The peer that sends the request.
    const DIRECTION: Direction;
    /// The `params` member of the request.
    type Params: Serialize + DeserializeOwned + JsonSchema;
    /// The `result` member of a successful response.
    type Result: Serialize + DeserializeOwned + JsonSchema;

    /// Builds the request frame for this method.
    fn request(id: impl Into<Id>, params: &Self::Params) -> Result<Request, serde_json::Error> {
        Ok(Request::new(id, Self::NAME, Some(named(params)?)))
    }
}

/// A method called with a notification, which expects no response.
pub trait NotificationMethod {
    /// The method name, which is also the routing kind.
    const NAME: &'static str;
    /// The peer that sends the notification.
    const DIRECTION: Direction;
    /// The `params` member of the notification.
    type Params: Serialize + DeserializeOwned + JsonSchema;

    /// Builds the notification frame for this method.
    fn notification(params: &Self::Params) -> Result<Notification, serde_json::Error> {
        Ok(Notification::new(Self::NAME, Some(named(params)?)))
    }
}

/// Serializes params as the named params JSON-RPC 2.0 allows. Every params
/// type in this module is a struct, so the error branch only fires for a
/// type that serializes as something other than an object.
fn named<P: Serialize>(params: &P) -> Result<Params, serde_json::Error> {
    match serde_json::to_value(params)? {
        serde_json::Value::Object(params) => Ok(Params::Object(params)),
        _ => Err(serde::ser::Error::custom(
            "params must serialize as an object",
        )),
    }
}

/// Declares a marker type for a method.
macro_rules! method {
    ($(#[$doc:meta])* $name:ident = $method:literal, request $params:ty => $result:ty, $direction:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug)]
        pub struct $name;

        impl RequestMethod for $name {
            const NAME: &'static str = $method;
            const DIRECTION: Direction = Direction::$direction;
            type Params = $params;
            type Result = $result;
        }
    };
    ($(#[$doc:meta])* $name:ident = $method:literal, notification $params:ty, $direction:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug)]
        pub struct $name;

        impl NotificationMethod for $name {
            const NAME: &'static str = $method;
            const DIRECTION: Direction = Direction::$direction;
            type Params = $params;
        }
    };
}

method! {
    /// Reads the whole thread, as a client does when it joins or reconnects.
    ThreadRead = "thread/read", request ThreadReadParams => Thread, ClientToDaemon
}

method! {
    /// Sends a prompt, which starts a turn.
    TurnStart = "turn/start", request TurnStartParams => TurnStartResult, ClientToDaemon
}

method! {
    /// Asks the agent to stop the running turn. The result is `null` once
    /// the daemon has passed the interrupt to the agent, and `turn/completed`
    /// follows.
    TurnInterrupt = "turn/interrupt", request TurnInterruptParams => (), ClientToDaemon
}

method! {
    /// Reports that a turn started.
    TurnStarted = "turn/started", notification TurnNotification, DaemonToClient
}

method! {
    /// Reports that a turn ended, with its final status and usage.
    TurnCompleted = "turn/completed", notification TurnNotification, DaemonToClient
}

method! {
    /// Reports a new item.
    ItemStarted = "item/started", notification ItemNotification, DaemonToClient
}

method! {
    /// Replaces an item with its new state. A terminal status ends the item.
    ItemUpdated = "item/updated", notification ItemNotification, DaemonToClient
}

method! {
    /// Appends streamed text to an item.
    ItemDelta = "item/delta", notification ItemDeltaParams, DaemonToClient
}

method! {
    /// Asks the user to approve a tool call.
    ApprovalRequest = "approval/request", request ApprovalParams => ApprovalResponse, DaemonToClient
}

method! {
    /// Asks the user the agent's questions.
    AskRequest = "ask/request", request AskParams => AskResponse, DaemonToClient
}

method! {
    /// Describes the session the connection authenticated with, so a client
    /// learns its user, the tenant to put in `routing.tenant` and when the
    /// coordinator will close the connection.
    AccountSessionRead = "account/session", request AccountSessionParams => AccountSession, ClientToCoordinator
}

method! {
    /// Registers the repository at a path on the daemon host. The daemon
    /// detects whether it uses jj or git and refuses a jj repository that is
    /// not colocated with git.
    RepositoryRegister = "repository/register", request RepositoryRegisterParams => Repository, ClientToDaemon
}

method! {
    /// Lists the repositories registered on the daemon.
    RepositoryList = "repository/list", request RepositoryListParams => RepositoryListResult, ClientToDaemon
}

method! {
    /// Records a task for a repository on a daemon, in the `created` state.
    TaskCreate = "task/create", request TaskCreateParams => Task, ClientToCoordinator
}

method! {
    /// Lists the tenant's tasks, and with `subscribe` asks for `task/changed`.
    TaskList = "task/list", request TaskListParams => TaskListResult, ClientToCoordinator
}

method! {
    /// Moves a task to another state or records its workspace.
    TaskUpdate = "task/update", request TaskUpdateParams => Task, ClientToCoordinator
}

method! {
    /// Reports a task after it was created or changed, to each connection
    /// that subscribed with `task/list`.
    TaskChangedNotice = "task/changed", notification TaskChanged, CoordinatorToClient
}

method! {
    /// Creates the workspace of a task in a registered repository, or
    /// returns the one the task already has there.
    WorkspaceCreate = "workspace/create", request WorkspaceCreateParams => Workspace, ClientToDaemon
}

method! {
    /// Removes the workspace of a task. Without `force` the daemon refuses
    /// a workspace that holds changes since its base.
    WorkspaceRemove = "workspace/remove", request WorkspaceRemoveParams => WorkspaceRemoveResult, ClientToDaemon
}

method! {
    /// Returns one page of the diff of a task's workspace against its base.
    WorkspaceDiffRead = "workspace/diff", request WorkspaceDiffParams => WorkspaceDiff, ClientToDaemon
}

method! {
    /// Resolves the environment of a task in its workspace. An `.envrc`
    /// without an approval is refused with `ENVRC_UNAPPROVED`, whose data
    /// asks the user to approve it.
    EnvironmentResolve = "environment/resolve", request EnvironmentResolveParams => Environment, ClientToDaemon
}

method! {
    /// Approves the `.envrc` of a task workspace for its repository, when
    /// the file still has the SHA-256 the params name. The result is `null`.
    EnvrcApprove = "envrc/approve", request EnvrcApproveParams => (), ClientToDaemon
}

method! {
    /// Reports a devShell while it builds, with the last lines of the build,
    /// and once more when it is ready or has failed, to every client of the
    /// tenant.
    EnvironmentStatusNotice = "environment/status", notification EnvironmentStatus, DaemonToClient
}

method! {
    /// Returns the last resolution of the environment of each task the
    /// daemon holds a workspace for.
    EnvironmentList = "environment/list", request EnvironmentListParams => EnvironmentListResult, ClientToDaemon
}

method! {
    /// Reports the outcome of a resolution of a task's environment, to
    /// every client of the tenant.
    EnvironmentChanged = "environment/changed", notification TaskEnvironment, DaemonToClient
}

method! {
    /// Reports that the agent process of a task started or exited, to every
    /// client of the tenant.
    AgentStatusNotice = "agent/status", notification AgentStatus, DaemonToClient
}

method! {
    /// Reports the state a daemon sees one of its tasks in, which the
    /// coordinator stores when the transition table allows it.
    TaskReportNotice = "task/report", notification TaskReport, DaemonToCoordinator
}

method! {
    /// Tells the daemon of a task that the task was archived, so it stops
    /// the agent.
    TaskArchivedNotice = "task/archived", notification TaskArchived, CoordinatorToDaemon
}

method! {
    /// Builds the landing commit of a task and sends its signing request to
    /// the native clients of the tenant. The result is the binding of that
    /// request.
    LandingStart = "landing/start", request LandingStartParams => SigningBinding, ClientToDaemon
}

method! {
    /// Asks a native client to sign the payload of a landing. Its id is the
    /// nonce of the binding, and a client that declines answers with an
    /// error.
    SigningRequest = "signing/request", request SigningRequestParams => SigningResult, DaemonToClient
}

method! {
    /// Reports how the daemon judged the answer to one of its signing
    /// requests, which the coordinator writes to the audit log.
    SigningReportNotice = "signing/report", notification SigningReport, DaemonToCoordinator
}

method! {
    /// Reads the draft review comments of a task.
    ReviewRead = "review/read", request ReviewReadParams => Review, ClientToDaemon
}

method! {
    /// Replaces the draft review comments of a task, when they are still at
    /// the revision the params name.
    ReviewSave = "review/save", request ReviewSaveParams => Review, ClientToDaemon
}

method! {
    /// Sends the draft review comments of a task to its agent as one prompt
    /// in a new turn, and removes them from the drafts.
    ReviewSubmit = "review/submit", request ReviewSubmitParams => ReviewSubmitResult, ClientToDaemon
}

method! {
    /// Asks the coordinator for an approval rule that answers a call, which
    /// the coordinator writes to the audit log before it answers.
    RuleMatch = "rule/match", request RuleMatchParams => RuleMatchResult, DaemonToCoordinator
}

method! {
    /// Reports a user's answer to an approval request, which the
    /// coordinator audits and, for a scope other than `once`, stores as a
    /// rule.
    ApprovalReportNotice = "approval/report", notification ApprovalReport, DaemonToCoordinator
}

method! {
    /// Lists the approval rules of the tenant.
    RuleList = "rule/list", request RuleListParams => RuleListResult, ClientToCoordinator
}

method! {
    /// Removes an approval rule, so it answers no later call.
    RuleRevoke = "rule/revoke", request RuleRevokeParams => (), ClientToCoordinator
}

method! {
    /// Lists the harnesses the daemon offers, with their models, the
    /// thinking levels of each model and the modes each harness takes.
    HarnessList = "harness/list", request HarnessListParams => HarnessListResult, ClientToDaemon
}

method! {
    /// Reports an approval request the daemon declined without asking the
    /// user, which the coordinator audits as a rejection by the daemon.
    ApprovalDeclinedNotice = "approval/declined", notification ApprovalDeclined, DaemonToCoordinator
}

method! {
    /// Reads the branch a landing of a task fast-forwards and its tip on
    /// `origin`, and fetches the tip when the repository lacks it.
    LandingTargetRead = "landing/target", request LandingTargetParams => LandingTarget, ClientToDaemon
}

/// The params of `thread/read`. The thread is `routing.thread`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadReadParams {}

/// The params of `turn/start`.
///
/// `model`, `thinking` and `mode` each apply to this turn and every later
/// turn of the task, and a turn that leaves one out keeps the choice of the
/// turn before. A client sends each one only to a daemon whose
/// `harness/list` reported it for the task's harness.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnStartParams {
    /// The prompt as Markdown.
    pub text: String,
    /// The agent of the task, such as `claude` or `codex`, which the first
    /// turn of a task must name. A later turn continues the session of the
    /// first, whatever it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A model id the harness reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// A thinking level id the harness reported for the turn's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// A mode the harness reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
}

/// The result of `turn/start`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnStartResult {
    /// The turn the prompt started.
    pub turn: TurnId,
}

/// The params of `turn/interrupt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnInterruptParams {
    /// The turn to stop.
    pub turn: TurnId,
}

/// The params of `turn/started` and `turn/completed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TurnNotification {
    /// The turn, with `items` left empty.
    pub turn: Turn,
}

/// The params of `item/started` and `item/updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ItemNotification {
    /// The turn the item belongs to.
    pub turn: TurnId,
    /// The item in full.
    pub item: Item,
}

/// The params of `item/delta`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemDeltaParams {
    /// The turn the item belongs to.
    pub turn: TurnId,
    /// The item that grows.
    pub item: ItemId,
    /// Text to append. It extends `text` of a message or thinking item and
    /// `output` of a tool call.
    pub text: String,
}

/// The params of `account/session`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountSessionParams {}

/// The result of `account/session`, which the coordinator's login endpoints
/// also return.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountSession {
    /// The tenant every envelope on this connection names in `routing.tenant`.
    pub tenant: TenantId,
    /// The coordinator's id for the user.
    pub user_id: String,
    /// The name the user logs in with.
    pub username: String,
    /// The name shown for the user, when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// When the session ends, in whole seconds since the Unix epoch. The
    /// coordinator closes the connection then, and the client logs in again.
    pub expires_at: u64,
}

#[cfg(test)]
mod tests {
    use schemars::SchemaGenerator;
    use serde_json::{Map, Value, json};

    use super::*;
    use crate::{Envelope, Message, Routing};

    fn routing(kind: &str) -> Routing {
        Routing {
            daemon: Some("devbox-1".into()),
            thread: Some("th-01".into()),
            ..Routing::new("acme".into(), kind)
        }
    }

    /// Sends a request through an envelope whose kind is the method name, as
    /// ADR 0008 requires, and decodes its params back.
    fn request_round_trip<M: RequestMethod>(params: &M::Params) -> M::Params {
        let frame = Message::Request(M::request(1, params).unwrap());
        let text =
            serde_json::to_string(&Envelope::new(routing(M::NAME), &frame).unwrap()).unwrap();
        let Message::Request(request) = Envelope::from_json(&text).unwrap().frame().unwrap() else {
            panic!("{} did not decode as a request", M::NAME);
        };
        assert_eq!(request.method, M::NAME);
        serde_json::from_value(serde_json::to_value(request.params).unwrap()).unwrap()
    }

    fn notification_round_trip<M: NotificationMethod>(params: &M::Params) -> M::Params {
        let frame = Message::Notification(M::notification(params).unwrap());
        let text =
            serde_json::to_string(&Envelope::new(routing(M::NAME), &frame).unwrap()).unwrap();
        let Message::Notification(notification) =
            Envelope::from_json(&text).unwrap().frame().unwrap()
        else {
            panic!("{} did not decode as a notification", M::NAME);
        };
        assert_eq!(notification.method, M::NAME);
        serde_json::from_value(serde_json::to_value(notification.params).unwrap()).unwrap()
    }

    #[test]
    fn method_names_are_stable() {
        let names = [
            ThreadRead::NAME,
            TurnStart::NAME,
            TurnInterrupt::NAME,
            TurnStarted::NAME,
            TurnCompleted::NAME,
            ItemStarted::NAME,
            ItemUpdated::NAME,
            ItemDelta::NAME,
            ApprovalRequest::NAME,
            AskRequest::NAME,
            AccountSessionRead::NAME,
            RepositoryRegister::NAME,
            RepositoryList::NAME,
            TaskCreate::NAME,
            TaskList::NAME,
            TaskUpdate::NAME,
            TaskChangedNotice::NAME,
            WorkspaceCreate::NAME,
            WorkspaceRemove::NAME,
            WorkspaceDiffRead::NAME,
            EnvironmentResolve::NAME,
            EnvrcApprove::NAME,
            EnvironmentStatusNotice::NAME,
            EnvironmentList::NAME,
            EnvironmentChanged::NAME,
            AgentStatusNotice::NAME,
            TaskReportNotice::NAME,
            TaskArchivedNotice::NAME,
            LandingStart::NAME,
            SigningRequest::NAME,
            SigningReportNotice::NAME,
            ReviewRead::NAME,
            ReviewSave::NAME,
            ReviewSubmit::NAME,
            RuleMatch::NAME,
            ApprovalReportNotice::NAME,
            RuleList::NAME,
            RuleRevoke::NAME,
            HarnessList::NAME,
            ApprovalDeclinedNotice::NAME,
            LandingTargetRead::NAME,
        ];
        assert_eq!(
            names,
            [
                "thread/read",
                "turn/start",
                "turn/interrupt",
                "turn/started",
                "turn/completed",
                "item/started",
                "item/updated",
                "item/delta",
                "approval/request",
                "ask/request",
                "account/session",
                "repository/register",
                "repository/list",
                "task/create",
                "task/list",
                "task/update",
                "task/changed",
                "workspace/create",
                "workspace/remove",
                "workspace/diff",
                "environment/resolve",
                "envrc/approve",
                "environment/status",
                "environment/list",
                "environment/changed",
                "agent/status",
                "task/report",
                "task/archived",
                "landing/start",
                "signing/request",
                "signing/report",
                "review/read",
                "review/save",
                "review/submit",
                "rule/match",
                "approval/report",
                "rule/list",
                "rule/revoke",
                "harness/list",
                "approval/declined",
                "landing/target",
            ]
        );
    }

    /// Reads the rows of the table in the module documentation as method,
    /// frame and direction.
    fn documented_methods() -> Vec<(String, String, String)> {
        include_str!("method.rs")
            .lines()
            .filter_map(|line| line.strip_prefix("//! | `"))
            .map(|row| {
                let cells: Vec<&str> = row.split(" | ").collect();
                (
                    cells[0].trim_end_matches('`').to_owned(),
                    cells[1].to_owned(),
                    cells[2].to_owned(),
                )
            })
            .collect()
    }

    fn request<M: RequestMethod>() -> (&'static str, &'static str, Direction) {
        (M::NAME, "request", M::DIRECTION)
    }

    fn notification<M: NotificationMethod>() -> (&'static str, &'static str, Direction) {
        (M::NAME, "notification", M::DIRECTION)
    }

    #[test]
    fn every_method_has_the_direction_its_documentation_names() {
        let bound = [
            request::<ThreadRead>(),
            request::<TurnStart>(),
            request::<TurnInterrupt>(),
            notification::<TurnStarted>(),
            notification::<TurnCompleted>(),
            notification::<ItemStarted>(),
            notification::<ItemUpdated>(),
            notification::<ItemDelta>(),
            request::<ApprovalRequest>(),
            request::<AskRequest>(),
            request::<AccountSessionRead>(),
            request::<RepositoryRegister>(),
            request::<RepositoryList>(),
            request::<TaskCreate>(),
            request::<TaskList>(),
            request::<TaskUpdate>(),
            notification::<TaskChangedNotice>(),
            request::<WorkspaceCreate>(),
            request::<WorkspaceRemove>(),
            request::<WorkspaceDiffRead>(),
            request::<EnvironmentResolve>(),
            request::<EnvrcApprove>(),
            notification::<EnvironmentStatusNotice>(),
            request::<EnvironmentList>(),
            notification::<EnvironmentChanged>(),
            notification::<AgentStatusNotice>(),
            notification::<TaskReportNotice>(),
            notification::<TaskArchivedNotice>(),
            request::<LandingStart>(),
            request::<SigningRequest>(),
            notification::<SigningReportNotice>(),
            request::<ReviewRead>(),
            request::<ReviewSave>(),
            request::<ReviewSubmit>(),
            request::<RuleMatch>(),
            notification::<ApprovalReportNotice>(),
            request::<RuleList>(),
            request::<RuleRevoke>(),
            request::<HarnessList>(),
            notification::<ApprovalDeclinedNotice>(),
            request::<LandingTargetRead>(),
        ];
        for (name, _, bound) in bound {
            assert_eq!(direction(name), Some(bound), "{name}");
        }
        assert_eq!(direction("landing/sign"), None);
        let bound: Vec<(String, String, String)> = bound
            .into_iter()
            .map(|(name, frame, direction)| {
                let direction = match direction {
                    Direction::ClientToDaemon => "client to daemon",
                    Direction::DaemonToClient => "daemon to client",
                    Direction::ClientToCoordinator => "client to coordinator",
                    Direction::CoordinatorToClient => "coordinator to client",
                    Direction::DaemonToCoordinator => "daemon to coordinator",
                    Direction::CoordinatorToDaemon => "coordinator to daemon",
                };
                (name.to_owned(), frame.to_owned(), direction.to_owned())
            })
            .collect();
        assert_eq!(bound, documented_methods());
    }

    #[test]
    fn directions_serialize_in_snake_case() {
        assert_eq!(
            serde_json::to_value(Direction::ClientToDaemon).unwrap(),
            json!("client_to_daemon")
        );
        assert_eq!(
            serde_json::to_value(Direction::DaemonToClient).unwrap(),
            json!("daemon_to_client")
        );
        assert_eq!(
            serde_json::to_value(Direction::ClientToCoordinator).unwrap(),
            json!("client_to_coordinator")
        );
        assert_eq!(
            serde_json::to_value(Direction::CoordinatorToClient).unwrap(),
            json!("coordinator_to_client")
        );
        assert_eq!(
            serde_json::to_value(Direction::DaemonToCoordinator).unwrap(),
            json!("daemon_to_coordinator")
        );
        assert_eq!(
            serde_json::to_value(Direction::CoordinatorToDaemon).unwrap(),
            json!("coordinator_to_daemon")
        );
    }

    #[test]
    fn every_method_travels_under_its_own_kind() {
        use crate::approval::{ApprovalPrompt, ApprovalScope};
        use crate::session::{ItemContent, ItemStatus, TurnStatus};

        let turn = TurnId::from("tu-1");
        assert_eq!(
            request_round_trip::<ThreadRead>(&ThreadReadParams {}),
            ThreadReadParams {}
        );
        let start = TurnStartParams {
            text: "fix the build".into(),
            agent: Some("codex".into()),
            model: Some("gpt-5.5-codex".into()),
            thinking: Some("high".into()),
            mode: Some(Mode::Plan),
        };
        assert_eq!(request_round_trip::<TurnStart>(&start), start);
        let later: TurnStartParams =
            serde_json::from_value(serde_json::json!({"text": "and the tests"})).unwrap();
        assert_eq!(
            later,
            TurnStartParams {
                text: "and the tests".into(),
                ..TurnStartParams::default()
            }
        );
        assert_eq!(
            request_round_trip::<HarnessList>(&HarnessListParams {}),
            HarnessListParams {}
        );
        let declined = ApprovalDeclined {
            task: "ta-1".into(),
            item: "it-4".into(),
            reason: crate::approval::DeclineReason::PlanOnly,
        };
        assert_eq!(
            notification_round_trip::<ApprovalDeclinedNotice>(&declined),
            declined
        );
        assert_eq!(
            serde_json::to_value(&declined).unwrap(),
            serde_json::json!({"task": "ta-1", "item": "it-4", "reason": "plan_only"})
        );
        let interrupt = TurnInterruptParams { turn: turn.clone() };
        assert_eq!(request_round_trip::<TurnInterrupt>(&interrupt), interrupt);
        let approval = ApprovalParams {
            turn: turn.clone(),
            item: "it-2".into(),
            prompt: ApprovalPrompt {
                call: "it-1".into(),
                tool: "Bash".into(),
                title: "ls".into(),
                reason: None,
                options: Vec::new(),
                scopes: vec![ApprovalScope::Once],
            },
        };
        assert_eq!(request_round_trip::<ApprovalRequest>(&approval), approval);
        let ask = AskParams {
            turn: turn.clone(),
            item: "it-3".into(),
            questions: Vec::new(),
        };
        assert_eq!(request_round_trip::<AskRequest>(&ask), ask);
        let matching = RuleMatchParams {
            task: "ta-1".into(),
            item: "it-2".into(),
            call: crate::approval::RuleCall {
                tool: "Edit".into(),
                input: serde_json::json!({"file_path": "src/main.rs"}),
                paths: vec!["src/main.rs".into()],
            },
        };
        assert_eq!(request_round_trip::<RuleMatch>(&matching), matching);
        let report = ApprovalReport {
            task: "ta-1".into(),
            item: "it-2".into(),
            request: Id::from("da-1"),
            client: Some("c-1".into()),
            effect: crate::approval::RuleEffect::Allow,
            scope: ApprovalScope::Once,
        };
        assert_eq!(
            notification_round_trip::<ApprovalReportNotice>(&report),
            report
        );
        assert_eq!(
            request_round_trip::<RuleList>(&RuleListParams {}),
            RuleListParams {}
        );
        let revoke = RuleRevokeParams {
            rule: "rule-1".into(),
        };
        assert_eq!(request_round_trip::<RuleRevoke>(&revoke), revoke);
        assert_eq!(
            request_round_trip::<AccountSessionRead>(&AccountSessionParams {}),
            AccountSessionParams {}
        );
        let register = RepositoryRegisterParams {
            path: "/srv/app".into(),
            shell: Some("ci".into()),
            packages: vec!["python3Packages.requests".into()],
        };
        assert_eq!(
            request_round_trip::<RepositoryRegister>(&register),
            register
        );
        assert_eq!(
            request_round_trip::<RepositoryList>(&RepositoryListParams {}),
            RepositoryListParams {}
        );
        let create = TaskCreateParams {
            daemon: "devbox-1".into(),
            repository: "angelia".into(),
            agent: "claude".into(),
        };
        assert_eq!(request_round_trip::<TaskCreate>(&create), create);
        let list = TaskListParams { subscribe: true };
        assert_eq!(request_round_trip::<TaskList>(&list), list);
        let update = TaskUpdateParams {
            task: "ta-1".into(),
            state: Some(crate::task::TaskState::Archived),
            workspace: None,
        };
        assert_eq!(request_round_trip::<TaskUpdate>(&update), update);
        let changed = TaskChanged {
            task: Task {
                id: "ta-1".into(),
                daemon: "devbox-1".into(),
                repository: "angelia".into(),
                agent: "claude".into(),
                workspace: Some("ws-1".into()),
                state: crate::task::TaskState::Running,
                revision: 3,
                created_at: 1_800_000_000_000,
                updated_at: 1_800_000_001_000,
                landing_stopped: None,
            },
        };
        assert_eq!(
            notification_round_trip::<TaskChangedNotice>(&changed),
            changed
        );
        let create = WorkspaceCreateParams {
            task: "ta-1".into(),
            repository: "re-1".into(),
        };
        assert_eq!(request_round_trip::<WorkspaceCreate>(&create), create);
        let remove = WorkspaceRemoveParams {
            task: "ta-1".into(),
            force: true,
        };
        assert_eq!(request_round_trip::<WorkspaceRemove>(&remove), remove);
        let diff = WorkspaceDiffParams {
            task: "ta-1".into(),
            tree: Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904".into()),
            offset: 100,
            limit: Some(50),
            whitespace: crate::workspace::Whitespace::IgnoreAmount,
        };
        assert_eq!(request_round_trip::<WorkspaceDiffRead>(&diff), diff);
        let resolve = EnvironmentResolveParams {
            task: "ta-1".into(),
            rebuild: true,
        };
        assert_eq!(request_round_trip::<EnvironmentResolve>(&resolve), resolve);
        let approve = EnvrcApproveParams {
            task: "ta-1".into(),
            sha256: "0".repeat(64),
        };
        assert_eq!(request_round_trip::<EnvrcApprove>(&approve), approve);
        let status = EnvironmentStatus {
            task: "ta-1".into(),
            source: crate::environment::EnvironmentSource::Flake,
            state: crate::environment::EnvironmentState::Building,
            shell: "devShells.x86_64-linux.default".into(),
            log: vec!["evaluating flake".into()],
            error: None,
        };
        assert_eq!(
            notification_round_trip::<EnvironmentStatusNotice>(&status),
            status
        );
        let list = EnvironmentListParams {};
        assert_eq!(request_round_trip::<EnvironmentList>(&list), list);
        let changed = TaskEnvironment {
            task: "ta-1".into(),
            phase: crate::environment::EnvironmentPhase::Failed,
            source: Some(crate::environment::EnvironmentSource::Flake),
            shell: Some("devShells.x86_64-linux.default".into()),
            log: vec!["error: build failed".into()],
            error: Some("the build failed".into()),
            approval: None,
            environment: None,
        };
        assert_eq!(
            notification_round_trip::<EnvironmentChanged>(&changed),
            changed
        );
        let agent = AgentStatus {
            task: "ta-1".into(),
            agent: "codex".into(),
            state: crate::agent::AgentState::Exited,
            code: Some(1),
            signal: None,
            stopped: None,
            log: vec!["not logged in".into()],
        };
        assert_eq!(notification_round_trip::<AgentStatusNotice>(&agent), agent);
        let report = TaskReport {
            task: "ta-1".into(),
            state: crate::task::TaskState::Review,
            landed: None,
            stopped: None,
        };
        assert_eq!(notification_round_trip::<TaskReportNotice>(&report), report);
        let archived = TaskArchived {
            task: "ta-1".into(),
        };
        assert_eq!(
            notification_round_trip::<TaskArchivedNotice>(&archived),
            archived
        );
        let person = crate::signing::CommitPerson {
            name: "Ada".into(),
            email: "ada@example.com".into(),
            seconds: 1_700_000_000,
            offset: 3600,
        };
        let start = LandingStartParams {
            task: "ta-1".into(),
            tree: "b".repeat(40),
            target: "refs/heads/main".into(),
            parent: "a".repeat(40),
            author: person.clone(),
            committer: person.clone(),
            message: "Land the task.\n".into(),
        };
        assert_eq!(request_round_trip::<LandingStart>(&start), start);
        let target = LandingTargetParams {
            task: "ta-1".into(),
            target: Some("refs/heads/main".into()),
        };
        assert_eq!(request_round_trip::<LandingTargetRead>(&target), target);
        let binding = SigningBinding {
            nonce: "0".repeat(32),
            tenant: "acme".into(),
            repository: "re-1".into(),
            task: "ta-1".into(),
            target: "refs/heads/main".into(),
            parent: "a".repeat(40),
        };
        let signing = SigningRequestParams {
            binding: binding.clone(),
            header: crate::signing::SignatureHeader::Gpgsig,
            payload: "tree b\n".into(),
            committer: person,
        };
        assert_eq!(request_round_trip::<SigningRequest>(&signing), signing);
        let report = SigningReport {
            nonce: binding.nonce,
            outcome: crate::signing::SigningOutcome::Rejected,
            reason: Some("the binding differs".into()),
        };
        assert_eq!(
            notification_round_trip::<SigningReportNotice>(&report),
            report
        );
        let read = ReviewReadParams {
            task: "ta-1".into(),
        };
        assert_eq!(request_round_trip::<ReviewRead>(&read), read);
        let save = ReviewSaveParams {
            task: "ta-1".into(),
            revision: 2,
            comments: vec![crate::review::ReviewComment {
                path: "src/lib.rs".into(),
                side: crate::review::ReviewSide::Old,
                start: 4,
                end: 6,
                text: "Keep this.".into(),
            }],
        };
        assert_eq!(request_round_trip::<ReviewSave>(&save), save);
        let submit = ReviewSubmitParams {
            task: "ta-1".into(),
            revision: 3,
            message: Some("Two things.".into()),
            agent: Some("codex".into()),
        };
        assert_eq!(request_round_trip::<ReviewSubmit>(&submit), submit);

        let started = TurnNotification {
            turn: Turn {
                id: turn.clone(),
                status: TurnStatus::InProgress,
                model: None,
                thinking: None,
                mode: None,
                usage: None,
                error: None,
                items: Vec::new(),
            },
        };
        assert_eq!(notification_round_trip::<TurnStarted>(&started), started);
        assert_eq!(notification_round_trip::<TurnCompleted>(&started), started);
        let item = ItemNotification {
            turn: turn.clone(),
            item: Item {
                id: "it-1".into(),
                status: ItemStatus::InProgress,
                content: ItemContent::AgentMessage { text: "Hel".into() },
            },
        };
        assert_eq!(notification_round_trip::<ItemStarted>(&item), item);
        assert_eq!(notification_round_trip::<ItemUpdated>(&item), item);
        let delta = ItemDeltaParams {
            turn,
            item: "it-1".into(),
            text: "lo".into(),
        };
        assert_eq!(notification_round_trip::<ItemDelta>(&delta), delta);
    }

    /// One line per schema definition naming its members, so a renamed type,
    /// member, tag or value changes the list.
    fn shape(defs: &Map<String, Value>) -> Vec<String> {
        fn reference(schema: &Value) -> Option<&str> {
            schema["$ref"].as_str()?.strip_prefix("#/$defs/")
        }
        fn members(schema: &Value, skip: &str) -> String {
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            let mut members: Vec<String> = schema["properties"]
                .as_object()
                .map(|properties| {
                    properties
                        .keys()
                        .filter(|key| *key != skip)
                        .map(|key| {
                            let optional = !required.contains(&json!(key));
                            format!("{key}{}", if optional { "?" } else { "" })
                        })
                        .collect()
                })
                .unwrap_or_default();
            members.extend(reference(schema).map(|name| format!("..{name}")));
            format!("{{{}}}", members.join(", "))
        }
        fn describe(schema: &Value) -> String {
            if let Some(variants) = schema["oneOf"].as_array() {
                let variants: Vec<String> = variants
                    .iter()
                    .map(
                        |variant| match variant["properties"]["type"]["const"].as_str() {
                            Some(tag) => format!("{tag} {}", members(variant, "type")),
                            None => variant["const"].as_str().unwrap_or("?").to_owned(),
                        },
                    )
                    .collect();
                variants.join(" | ")
            } else if let Some(values) = schema["enum"].as_array() {
                let values: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
                values.join(" | ")
            } else if schema.get("properties").is_some() {
                members(schema, "")
            } else {
                schema["type"].as_str().unwrap_or("?").to_owned()
            }
        }
        defs.iter()
            .map(|(name, schema)| format!("{name} = {}", describe(schema)))
            .collect()
    }

    #[test]
    fn schema_shape_is_stable() {
        let mut generator = SchemaGenerator::default();
        generator.subschema_for::<ThreadReadParams>();
        generator.subschema_for::<Thread>();
        generator.subschema_for::<TurnStartParams>();
        generator.subschema_for::<TurnStartResult>();
        generator.subschema_for::<TurnInterruptParams>();
        generator.subschema_for::<TurnNotification>();
        generator.subschema_for::<ItemNotification>();
        generator.subschema_for::<ItemDeltaParams>();
        generator.subschema_for::<ApprovalParams>();
        generator.subschema_for::<ApprovalResponse>();
        generator.subschema_for::<AskParams>();
        generator.subschema_for::<AskResponse>();
        generator.subschema_for::<AccountSessionParams>();
        generator.subschema_for::<AccountSession>();
        generator.subschema_for::<RepositoryRegisterParams>();
        generator.subschema_for::<Repository>();
        generator.subschema_for::<RepositoryListParams>();
        generator.subschema_for::<RepositoryListResult>();
        generator.subschema_for::<TaskCreateParams>();
        generator.subschema_for::<TaskListParams>();
        generator.subschema_for::<TaskListResult>();
        generator.subschema_for::<TaskUpdateParams>();
        generator.subschema_for::<TaskChanged>();
        generator.subschema_for::<WorkspaceCreateParams>();
        generator.subschema_for::<Workspace>();
        generator.subschema_for::<WorkspaceRemoveParams>();
        generator.subschema_for::<WorkspaceRemoveResult>();
        generator.subschema_for::<WorkspaceDiffParams>();
        generator.subschema_for::<WorkspaceDiff>();
        generator.subschema_for::<EnvironmentResolveParams>();
        generator.subschema_for::<Environment>();
        generator.subschema_for::<EnvrcApproveParams>();
        generator.subschema_for::<crate::environment::EnvrcApprovalRequest>();
        generator.subschema_for::<EnvironmentStatus>();
        generator.subschema_for::<EnvironmentListParams>();
        generator.subschema_for::<EnvironmentListResult>();
        generator.subschema_for::<TaskEnvironment>();
        generator.subschema_for::<AgentStatus>();
        generator.subschema_for::<TaskReport>();
        generator.subschema_for::<TaskArchived>();
        generator.subschema_for::<LandingStartParams>();
        generator.subschema_for::<LandingTargetParams>();
        generator.subschema_for::<LandingTarget>();
        generator.subschema_for::<SigningBinding>();
        generator.subschema_for::<SigningRequestParams>();
        generator.subschema_for::<SigningResult>();
        generator.subschema_for::<SigningReport>();
        generator.subschema_for::<ReviewReadParams>();
        generator.subschema_for::<Review>();
        generator.subschema_for::<ReviewSaveParams>();
        generator.subschema_for::<ReviewSubmitParams>();
        generator.subschema_for::<ReviewSubmitResult>();
        generator.subschema_for::<HarnessListParams>();
        generator.subschema_for::<HarnessListResult>();
        generator.subschema_for::<ApprovalDeclined>();
        let expected = [
            "AccountSession = {display_name?, expires_at, tenant, user_id, username}",
            "AccountSessionParams = object",
            "AgentState = running | exited",
            "AgentStatus = {agent, code?, log?, signal?, state, stopped?, task}",
            "AgentStop = archive | shutdown | restart",
            "Answer = {choices?, question, text?}",
            "Approval = {decision?, prompt}",
            "ApprovalDecision = {option, rule?, scope}",
            "ApprovalDeclined = {item, reason, task}",
            "ApprovalOption = {id, kind, label}",
            "ApprovalOptionKind = allow_once | allow_always | reject_once | reject_always",
            "ApprovalParams = {item, prompt, turn}",
            "ApprovalPrompt = {call, options, reason?, scopes, title, tool}",
            "ApprovalResponse = {option, scope}",
            "ApprovalScope = once {} | task {target} | repository {target}",
            "AskForm = {answers?, questions}",
            "AskParams = {item, questions, turn}",
            "AskResponse = {answers}",
            "Choice = {description?, id, label}",
            "CommitPerson = {email, name, offset, seconds}",
            "DaemonId = string",
            "DeclineReason = plan_only",
            "Diff = {changes, output?}",
            "Environment = {flake?, set, source, task, unset}",
            "EnvironmentListParams = object",
            "EnvironmentListResult = {environments}",
            "EnvironmentPhase = building | ready | approval | failed",
            "EnvironmentResolveParams = {rebuild?, task}",
            "EnvironmentSource = envrc | flake | fallback | devenv",
            "EnvironmentState = building | ready | failed",
            "EnvironmentStatus = {error?, log?, shell, source, state, task}",
            "EnvrcApprovalRequest = {content, path, repository, sha256, task}",
            "EnvrcApproveParams = {sha256, task}",
            "FileChange = {change, diff, new_path?, path}",
            "FileChangeKind = add | delete | update",
            "FlakeShell = {build_ms, cache_hit, lock?, lock_drift, shell}",
            "Harness = {agent, error?, models?, modes?, name, ready}",
            "HarnessListParams = object",
            "HarnessListResult = {harnesses}",
            "HarnessModel = {default?, default_level?, description?, hidden?, id, levels?, name}",
            "Item = {content, id, status}",
            "ItemContent = user_message {text} | agent_message {text} | thinking {text} | tool_call {..ToolCall} | diff {..Diff} | todo_list {..TodoList} | approval {..Approval} | ask_form {..AskForm}",
            "ItemDeltaParams = {item, text, turn}",
            "ItemId = string",
            "ItemNotification = {item, turn}",
            "ItemStatus = pending | in_progress | completed | failed",
            "LandingStartParams = {author, committer, message, parent, target, task, tree}",
            "LandingStopCode = target_moved | checks_failed | checks_timed_out | push_refused | signature_rejected | signing_declined | no_forge | forge_failed | failed",
            "LandingStopped = {code, message}",
            "LandingTarget = {parent, target}",
            "LandingTargetParams = {target?, task}",
            "Mode = build | plan",
            "Question = {choices?, free_text?, header?, id, multiple?, recommended?, text}",
            "Repository = {id, packages?, path, shell?, vcs}",
            "RepositoryId = string",
            "RepositoryListParams = object",
            "RepositoryListResult = {repositories}",
            "RepositoryRegisterParams = {packages?, path, shell?}",
            "Review = {comments, revision, task}",
            "ReviewComment = {end, path, side?, start, text}",
            "ReviewReadParams = {task}",
            "ReviewSaveParams = {comments, revision, task}",
            "ReviewSide = new | old",
            "ReviewSubmitParams = {agent?, message?, revision, task}",
            "ReviewSubmitResult = {review, turn}",
            "RuleId = string",
            "RuleTarget = call {input, tool} | file {path, tool} | directory {path, tool}",
            "SignatureHeader = gpgsig | gpgsig-sha256",
            "SigningBinding = {nonce, parent, repository, target, task, tenant}",
            "SigningOutcome = signed | declined | rejected",
            "SigningReport = {nonce, outcome, reason?}",
            "SigningRequestParams = {binding, committer, header, payload}",
            "SigningResult = {binding, signature}",
            "Task = {agent, created_at, daemon, id, landing_stopped?, repository, revision, state, updated_at, workspace?}",
            "TaskArchived = {task}",
            "TaskChanged = {task}",
            "TaskCreateParams = {agent, daemon, repository}",
            "TaskEnvironment = {approval?, environment?, error?, log?, phase, shell?, source?, task}",
            "TaskId = string",
            "TaskLanded = {commit, repository, signer, target}",
            "TaskListParams = {subscribe?}",
            "TaskListResult = {tasks}",
            "TaskReport = {landed?, state, stopped?, task}",
            "TaskState = created | preparing | running | waiting | review | landing | landed | failed | archived",
            "TaskUpdateParams = {state?, task, workspace?}",
            "TenantId = string",
            "ThinkingLevel = {description?, id, name}",
            "Thread = {id, mode?, model?, thinking?, turns?}",
            "ThreadId = string",
            "ThreadReadParams = object",
            "TodoEntry = {active_text?, phase?, status, text}",
            "TodoList = {entries, explanation?}",
            "TodoStatus = pending | in_progress | completed",
            "ToolCall = {exit_code?, input, kind, name, output?, title}",
            "ToolKind = read | edit | delete | move | search | execute | think | fetch | other",
            "Turn = {error?, id, items?, mode?, model?, status, thinking?, usage?}",
            "TurnId = string",
            "TurnInterruptParams = {turn}",
            "TurnNotification = {turn}",
            "TurnStartParams = {agent?, mode?, model?, text, thinking?}",
            "TurnStartResult = {turn}",
            "TurnStatus = in_progress | completed | interrupted | failed",
            "Usage = {cached_input_tokens?, context_tokens?, context_window?, cost_usd?, input_tokens, output_tokens}",
            "Vcs = jj | git",
            "Whitespace = show | ignore_amount | ignore_all",
            "Workspace = {base, path, repository, task, vcs}",
            "WorkspaceCreateParams = {repository, task}",
            "WorkspaceDiff = {added, base, changes, files, next?, removed, task, tree}",
            "WorkspaceDiffParams = {limit?, offset?, task, tree?, whitespace?}",
            "WorkspaceFileChange = {added, binary?, change, diff, new_path?, omitted?, path, removed, whitespace_only?}",
            "WorkspaceRemoveParams = {force?, task}",
            "WorkspaceRemoveResult = {removed}",
        ];
        assert_eq!(shape(generator.definitions()), expected);
    }
}
