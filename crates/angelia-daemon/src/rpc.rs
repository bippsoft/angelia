//! The envelopes the coordinator routes to the daemon under ADR 0051.
//!
//! The daemon answers `repository/register` and `repository/list` of
//! ADR 0055 from its [`Registry`], `workspace/create` and `workspace/remove`
//! of ADR 0057 and `workspace/diff` of ADR 0063 from its [`Workspaces`],
//! `environment/resolve` and `envrc/approve` of ADR 0061 from its
//! [`Approvals`], [`DevShells`] and [`Fallback`] in the workspace of the
//! task, and every other request with method not found. The answer keeps
//! the routing of the request, which names the client in `routing.client`
//! and the id in `routing.request`, so the coordinator returns it to the
//! client that asked. A request whose payload method differs from its kind
//! is an invalid request, as ADR 0008 requires of a receiver. Notifications
//! and responses get no answer. `landing/start` of ADR 0072 goes to
//! [`Signings`], which also judges each answer to its `signing/request`
//! and lands the commit of an accepted one under ADR 0076. `landing/target`
//! of ADR 0090 reads the target and its tip on `origin` beforehand.
//!
//! `thread/read`, `turn/start` and `turn/interrupt` of ADR 0008 go to the
//! [`Sessions`] of ADR 0070, under the task the thread is named by, and a
//! client's response to `approval/request` or `ask/request` goes to the
//! request it answers. A turn runs in the environment `environment/resolve`
//! resolved last for its task, or resolves it first.
//!
//! `review/read` and `review/save` of ADR 0075 go to the [`Reviews`], and
//! `review/submit` sends the prompt the drafts render to as a turn, the way
//! `turn/start` does, under the task its params name.
//!
//! A `task/archived` notification from the coordinator stops the agent of
//! the task under ADR 0065, and `environment/resolve` is refused while the
//! agent of its task runs, since ADR 0061 relies on no agent running in a
//! workspace while its `.envrc` loads.
//!
//! While a devShell builds under ADR 0062, the daemon sends
//! `environment/status` under the routing of the request without `client`
//! and `request`, so the coordinator passes it to every client of the
//! tenant. Those notifications go out through [`Host::notices`], and a
//! connection that is down misses them. Each outcome of a resolution
//! replaces the task's record in [`Records`] under ADR 0078 and goes to the
//! same clients as `environment/changed`, and `environment/list` returns
//! every record.

use std::path::Path;
use std::sync::Arc;

use angelia_protocol::agent::TaskArchived;
use angelia_protocol::environment::{
    Environment, EnvironmentListParams, EnvironmentListResult, EnvironmentResolveParams,
    EnvironmentStatus, EnvrcApproveParams,
};
use angelia_protocol::harness::HarnessListParams;
use angelia_protocol::method::{
    EnvironmentChanged, EnvironmentList, EnvironmentResolve, EnvironmentStatusNotice, EnvrcApprove,
    HarnessList, LandingStart, LandingTargetRead, NotificationMethod, RepositoryList,
    RepositoryRegister, RequestMethod, ReviewRead, ReviewSave, ReviewSubmit, SigningRequest,
    TaskArchivedNotice, ThreadRead, ThreadReadParams, TurnInterrupt, TurnInterruptParams,
    TurnStart, TurnStartParams, TurnStartResult, WorkspaceCreate, WorkspaceDiffRead,
    WorkspaceRemove,
};
use angelia_protocol::repository::{
    RepositoryListParams, RepositoryListResult, RepositoryRegisterParams, Vcs,
};
use angelia_protocol::review::{
    ReviewReadParams, ReviewSaveParams, ReviewSubmitParams, ReviewSubmitResult,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::{
    WorkspaceCreateParams, WorkspaceDiffParams, WorkspaceRemoveParams, WorkspaceRemoveResult,
};
use angelia_protocol::{
    Envelope, ErrorObject, Message, Params, Request, Response, Routing, error_code,
};
use serde_json::Value;

use crate::agent::{Supervisor, claude};
use crate::enroll::EnrollError;
use crate::environment::envrc::Approvals;
use crate::environment::fallback::Fallback;
use crate::environment::flake::DevShells;
use crate::environment::record::Records;
use crate::environment::{self, EnvironmentError, Project, ResolvedEnvironment, Sources};
use crate::harness::Harnesses;
use crate::landing;
use crate::repository::{Registry, Tools};
use crate::review::Reviews;
use crate::session::{Sessions, TurnContext};
use crate::signing::Signings;
use crate::workspace::Workspaces;

/// The state the daemon answers requests from, read from the state
/// directory once at the start and kept across connections.
pub struct Host {
    pub registry: Registry,
    pub workspaces: Workspaces,
    pub approvals: Approvals,
    pub devshells: DevShells,
    pub agents: Supervisor,
    pub sessions: Sessions,
    pub harnesses: Harnesses,
    pub fallback: Fallback,
    pub signings: Signings,
    pub reviews: Reviews,
    pub environments: Records,
    /// The text of each notification the daemon sends on its own, which
    /// the open connection passes to the coordinator.
    pub notices: tokio::sync::broadcast::Sender<String>,
}

/// How many notifications wait for a slow connection before it misses some.
/// A turn streams one `item/delta` per chunk of text, and the
/// `item/updated` that ends each item carries its whole text again.
const NOTICES: usize = 1024;

impl Host {
    pub fn load(state: &Path, tools: Tools, landing: landing::Config) -> Result<Self, EnrollError> {
        let notices = tokio::sync::broadcast::channel(NOTICES).0;
        let agents = Supervisor::new(tools.agents.clone(), state, notices.clone());
        let claude = claude::Options {
            relay: std::env::current_exe().ok(),
            sockets: state.join("mcp"),
            prompt_timeout: claude::PROMPT_TIMEOUT,
        };
        Ok(Self {
            sessions: Sessions::new(agents.clone(), claude, notices.clone()),
            harnesses: Harnesses::new(agents.clone(), state),
            agents,
            registry: Registry::load(state, tools)?,
            workspaces: Workspaces::load(state)?,
            approvals: Approvals::load(state)?,
            devshells: DevShells::new(state, "nix".into()),
            fallback: Fallback::from_env(state),
            signings: Signings::new(notices.clone(), state.to_owned(), landing),
            reviews: Reviews::load(state)?,
            environments: Records::load(state)?,
            notices,
        })
    }

    /// Sends `environment/status` for `status` under `routing`, and keeps
    /// it as the record of a build that has not ended.
    fn environment_status(&self, routing: &Routing, status: &EnvironmentStatus) {
        self.environments.status(status);
        self.to_tenant::<EnvironmentStatusNotice>(routing, status);
    }

    /// Sends the notification `N` under `routing` without `client` and
    /// `request`, so the coordinator passes it to every client of the
    /// tenant.
    fn to_tenant<N: NotificationMethod>(&self, routing: &Routing, params: &N::Params) {
        let routing = Routing {
            kind: N::NAME.to_owned(),
            client: None,
            request: None,
            ..routing.clone()
        };
        let Ok(notification) = N::notification(params) else {
            return;
        };
        let text = Envelope::new(routing, &Message::Notification(notification))
            .ok()
            .and_then(|envelope| serde_json::to_string(&envelope).ok());
        if let Some(text) = text {
            // No receiver means no connection is open, and the status is lost.
            let _ = self.notices.send(text);
        }
    }
}

/// The text to send back for the text message `text`, if any.
pub async fn answer(host: Arc<Host>, text: String) -> Option<String> {
    let envelope = match Envelope::from_json(&text) {
        Ok(envelope) => envelope,
        Err(error) => {
            eprintln!("Ignored a message from the coordinator: {error}.");
            return None;
        }
    };
    let response = match envelope.frame() {
        Ok(Message::Request(request)) => {
            let id = request.id.clone();
            match call(&host, &envelope.routing, request).await {
                Ok(result) => Response::result(id, result),
                Err(error) => Response::error(Some(id), error),
            }
        }
        Ok(Message::Notification(notification)) => {
            if notification.method == TaskArchivedNotice::NAME {
                match params::<TaskArchived>(notification.params) {
                    Ok(archived) => {
                        host.agents.archived(&archived.task).await;
                        host.sessions.archived(&archived.task);
                        host.reviews.archived(&archived.task).await;
                    }
                    Err(error) => eprintln!("Ignored a `task/archived`: {}.", error.message),
                }
            }
            return None;
        }
        Ok(Message::Response(response)) => {
            if envelope.routing.kind == SigningRequest::NAME {
                (host.signings)
                    .answer(
                        &host.registry,
                        &host.workspaces,
                        &envelope.routing,
                        response,
                    )
                    .await;
            } else {
                host.sessions.respond_from(&envelope.routing, response);
            }
            return None;
        }
        // A frame that did not decode has no id to read.
        Err(error) => Response::error(
            envelope.routing.request.clone(),
            ErrorObject::new(error_code::INVALID_REQUEST, error.to_string()),
        ),
    };
    let envelope = Envelope::new(envelope.routing, &Message::Response(response)).ok()?;
    serde_json::to_string(&envelope).ok()
}

async fn call(host: &Host, routing: &Routing, request: Request) -> Result<Value, ErrorObject> {
    let registry = &host.registry;
    match request.method.as_str() {
        RepositoryRegister::NAME => {
            let params: RepositoryRegisterParams = params(request.params)?;
            let shell = params.shell.as_deref();
            let repository = registry
                .register_with(&params.path, shell, &params.packages)
                .await
                .map_err(|error| {
                    eprintln!("Refused to register {}: {error}.", params.path);
                    error.to_error_object()
                })?;
            let vcs = match repository.vcs {
                Vcs::Jj => "jj",
                Vcs::Git => "git",
            };
            println!(
                "Registered the {vcs} repository {} at {}.",
                repository.id, repository.path
            );
            result::<RepositoryRegister>(&repository)
        }
        RepositoryList::NAME => {
            let _: RepositoryListParams = params(request.params)?;
            let repositories = registry.list();
            result::<RepositoryList>(&RepositoryListResult { repositories })
        }
        WorkspaceCreate::NAME => {
            let params: WorkspaceCreateParams = params(request.params)?;
            let workspace = host
                .workspaces
                .create(registry, &params.task, &params.repository)
                .await
                .map_err(|error| {
                    eprintln!("Refused the workspace of task {}: {error}.", params.task);
                    error.to_error_object()
                })?;
            println!(
                "Created the workspace of task {} at {} from {}.",
                workspace.task, workspace.path, workspace.base
            );
            result::<WorkspaceCreate>(&workspace)
        }
        WorkspaceRemove::NAME => {
            let params: WorkspaceRemoveParams = params(request.params)?;
            let removed = host
                .workspaces
                .remove(registry, &params.task, params.force)
                .await
                .map_err(|error| {
                    eprintln!("Kept the workspace of task {}: {error}.", params.task);
                    error.to_error_object()
                })?;
            if removed {
                println!("Removed the workspace of task {}.", params.task);
                if let Err(error) = host.environments.forget(&params.task).await {
                    eprintln!(
                        "Kept the environment record of task {}: {error}.",
                        params.task
                    );
                }
            }
            result::<WorkspaceRemove>(&WorkspaceRemoveResult { removed })
        }
        WorkspaceDiffRead::NAME => {
            let params: WorkspaceDiffParams = params(request.params)?;
            let diff = host
                .workspaces
                .diff(registry, &params)
                .await
                .map_err(|error| {
                    eprintln!("Refused the diff of task {}: {error}.", params.task);
                    error.to_error_object()
                })?;
            result::<WorkspaceDiffRead>(&diff)
        }
        EnvironmentResolve::NAME => {
            let params: EnvironmentResolveParams = params(request.params)?;
            let (_, environment) = resolve(host, routing, &params.task, params.rebuild).await?;
            result::<EnvironmentResolve>(&environment)
        }
        EnvironmentList::NAME => {
            let _: EnvironmentListParams = params(request.params)?;
            let environments = host.environments.list();
            result::<EnvironmentList>(&EnvironmentListResult { environments })
        }
        ThreadRead::NAME => {
            let _: ThreadReadParams = params(request.params)?;
            let task = thread_of(routing)?;
            let thread = host.sessions.read(&task);
            // The client that reads the thread receives the requests of the
            // thread that still wait, under ADR 0089.
            if let Some(client) = &routing.client {
                host.sessions.send_waiting_to(&task, client);
            }
            result::<ThreadRead>(&thread)
        }
        TurnStart::NAME => {
            let params: TurnStartParams = params(request.params)?;
            let task = thread_of(routing)?;
            let started = turn(host, routing, &task, params).await?;
            result::<TurnStart>(&started)
        }
        TurnInterrupt::NAME => {
            let params: TurnInterruptParams = params(request.params)?;
            let task = thread_of(routing)?;
            host.sessions.interrupt(&task, &params.turn).await?;
            println!("Interrupted turn {} of task {task}.", params.turn);
            result::<TurnInterrupt>(&())
        }
        EnvrcApprove::NAME => {
            let params: EnvrcApproveParams = params(request.params)?;
            let workspace = workspace_of(host, &params.task).await?;
            host.approvals
                .approve(&workspace, &params.sha256)
                .await
                .map_err(|error| {
                    eprintln!(
                        "Refused to approve the .envrc of task {}: {error}.",
                        params.task
                    );
                    error.to_error_object()
                })?;
            println!(
                "Approved the .envrc with the SHA-256 {} for the repository {}.",
                params.sha256, workspace.repository
            );
            result::<EnvrcApprove>(&())
        }
        ReviewRead::NAME => {
            let params: ReviewReadParams = params(request.params)?;
            result::<ReviewRead>(&host.reviews.read(&params.task).await)
        }
        ReviewSave::NAME => {
            let params: ReviewSaveParams = params(request.params)?;
            let task = params.task.clone();
            let review = host.reviews.save(params).await.map_err(|error| {
                eprintln!("Refused the review of task {task}: {error}.");
                error.to_error_object()
            })?;
            result::<ReviewSave>(&review)
        }
        ReviewSubmit::NAME => {
            let params: ReviewSubmitParams = params(request.params)?;
            let task = params.task.clone();
            let batch = host.reviews.batch(&params).await.map_err(|error| {
                eprintln!("Refused to send the review of task {task}: {error}.");
                error.to_error_object()
            })?;
            let turn_params = TurnStartParams {
                text: batch.text.clone(),
                agent: params.agent,
                ..TurnStartParams::default()
            };
            let started = turn(host, routing, &task, turn_params).await?;
            let review = host.reviews.sent(batch).await;
            result::<ReviewSubmit>(&ReviewSubmitResult {
                turn: started.turn,
                review,
            })
        }
        LandingStart::NAME => {
            let params = params(request.params)?;
            let binding = host
                .signings
                .start(registry, &host.workspaces, routing, params)
                .await
                .inspect_err(|error| eprintln!("Refused a landing: {}.", error.message))?;
            result::<LandingStart>(&binding)
        }
        LandingTargetRead::NAME => {
            let params = params(request.params)?;
            let target = crate::signing::target(registry, &host.workspaces, params)
                .await
                .inspect_err(|error| {
                    eprintln!("Cannot read a landing target: {}.", error.message)
                })?;
            result::<LandingTargetRead>(&target)
        }
        HarnessList::NAME => {
            let _: HarnessListParams = params(request.params)?;
            result::<HarnessList>(&host.harnesses.list().await)
        }
        method => Err(ErrorObject::new(
            error_code::METHOD_NOT_FOUND,
            format!("the method `{method}` is not available on this daemon"),
        )),
    }
}

/// Starts a turn of `task` in its workspace and the environment resolved
/// last for it, or resolved now.
async fn turn(
    host: &Host,
    routing: &Routing,
    task: &TaskId,
    params: TurnStartParams,
) -> Result<TurnStartResult, ErrorObject> {
    let workspace = workspace_of(host, task).await?;
    let environment = match host.sessions.environment(task) {
        Some(environment) => environment,
        None => resolve(host, routing, task, false).await?.0,
    };
    let context = TurnContext {
        workspace,
        environment,
    };
    let started = host
        .sessions
        .turn(&routing.tenant, task, params, context)
        .await
        .inspect_err(|error| {
            eprintln!("Refused a turn of task {task}: {}.", error.message);
        })?;
    println!("Started turn {} of task {task}.", started.turn);
    Ok(started)
}

/// Resolves the environment of `task` in its workspace, and keeps it for
/// the task's next turn. The outcome replaces the task's record and goes
/// to every client of the tenant.
async fn resolve(
    host: &Host,
    routing: &Routing,
    task: &TaskId,
    rebuild: bool,
) -> Result<(ResolvedEnvironment, Environment), ErrorObject> {
    let registry = &host.registry;
    let workspace = workspace_of(host, task).await?;
    if host.agents.is_running(task) {
        return Err(EnvironmentError::Refused(format!(
            "the agent of task {task} runs, so stop it before its environment resolves again"
        ))
        .to_error_object());
    }
    let sources = Sources {
        approvals: &host.approvals,
        devshells: &host.devshells,
        fallback: &host.fallback,
        tools: registry.tools(),
    };
    let repository = registry.get(&workspace.repository);
    let project = Project {
        shell: repository
            .as_ref()
            .and_then(|repository| repository.shell.as_deref()),
        packages: repository
            .as_ref()
            .map_or(&[], |repository| repository.packages.as_slice()),
    };
    let status = |status: &EnvironmentStatus| host.environment_status(routing, status);
    let outcome = environment::resolve(&sources, &workspace, project, rebuild, &status)
        .await
        .map(|(resolved, flake)| {
            let mut environment = resolved.describe(task.clone());
            environment.flake = flake;
            (resolved, environment)
        });
    let record = host
        .environments
        .settle(task, outcome.as_ref().map(|(_, environment)| environment))
        .await;
    if let Some(record) = record {
        host.to_tenant::<EnvironmentChanged>(routing, &record);
    }
    let (resolved, environment) = outcome.map_err(|error| {
        eprintln!("Refused the environment of task {task}: {error}.");
        error.to_error_object()
    })?;
    println!(
        "Resolved the environment of task {task} from its {:?} with {} variables set and {} removed.",
        resolved.source,
        resolved.set.len(),
        resolved.unset.len()
    );
    host.sessions.resolved(task, resolved.clone());
    Ok((resolved, environment))
}

/// The task the thread of a session method is named by, under ADR 0068.
fn thread_of(routing: &Routing) -> Result<TaskId, ErrorObject> {
    routing
        .thread
        .as_ref()
        .map(|thread| TaskId::from(thread.as_str()))
        .ok_or_else(|| {
            ErrorObject::new(
                error_code::INVALID_REQUEST,
                format!("`{}` needs the task in `routing.thread`", routing.kind),
            )
        })
}

/// The workspace of `task`, whose environment the environment methods
/// concern.
async fn workspace_of(
    host: &Host,
    task: &TaskId,
) -> Result<angelia_protocol::workspace::Workspace, ErrorObject> {
    host.workspaces.get(task).await.ok_or_else(|| {
        EnvironmentError::Refused(format!("the task {task} has no workspace on this daemon"))
            .to_error_object()
    })
}

/// Decodes named params, treating absent params as an empty object.
fn params<P: serde::de::DeserializeOwned>(params: Option<Params>) -> Result<P, ErrorObject> {
    let object = match params {
        None => serde_json::Map::new(),
        Some(Params::Object(object)) => object,
        Some(Params::Array(_)) => {
            return Err(ErrorObject::new(
                error_code::INVALID_PARAMS,
                "this method takes named params",
            ));
        }
    };
    serde_json::from_value(Value::Object(object))
        .map_err(|error| ErrorObject::new(error_code::INVALID_PARAMS, error.to_string()))
}

fn result<M: RequestMethod>(result: &M::Result) -> Result<Value, ErrorObject> {
    serde_json::to_value(result)
        .map_err(|error| ErrorObject::new(error_code::INTERNAL_ERROR, error.to_string()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::repository::tests::TempDir;

    fn routed(kind: &str, payload: Value) -> String {
        json!({
            "version": 1,
            "routing": {"tenant": "default", "daemon": "d-1", "kind": kind, "client": "cl-1", "request": 7},
            "payload": payload,
        })
        .to_string()
    }

    /// Answers `text` with a registry in `temp`.
    fn answer_in(temp: &TempDir, text: String) -> Option<String> {
        let host = Arc::new(
            Host::load(
                &temp.0.join("state"),
                Tools::default(),
                landing::Config::default(),
            )
            .unwrap(),
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(answer(host, text))
    }

    fn parse(text: Option<String>) -> Value {
        serde_json::from_str(&text.expect("an answer")).unwrap()
    }

    #[test]
    fn a_request_is_answered_under_its_own_routing() {
        let temp = TempDir::new();
        let answer = parse(answer_in(
            &temp,
            routed(
                "model/list",
                json!({"jsonrpc": "2.0", "id": 7, "method": "model/list"}),
            ),
        ));
        assert_eq!(
            answer["routing"],
            json!({"tenant": "default", "daemon": "d-1", "kind": "model/list", "client": "cl-1", "request": 7})
        );
        assert_eq!(answer["payload"]["id"], 7);
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::METHOD_NOT_FOUND
        );
    }

    #[test]
    fn a_kind_that_differs_from_the_method_is_an_invalid_request() {
        let temp = TempDir::new();
        let answer = parse(answer_in(
            &temp,
            routed(
                "repository/list",
                json!({"jsonrpc": "2.0", "id": 7, "method": "repository/register"}),
            ),
        ));
        assert_eq!(answer["payload"]["id"], 7);
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::INVALID_REQUEST
        );
    }

    #[tokio::test]
    async fn a_client_that_reads_a_thread_receives_its_waiting_request() {
        use angelia_protocol::approval::{ApprovalParams, ApprovalPrompt, ApprovalScope};
        use angelia_protocol::method::ApprovalRequest;

        let temp = TempDir::new();
        let host = Arc::new(
            Host::load(
                &temp.0.join("state"),
                Tools::default(),
                landing::Config::default(),
            )
            .unwrap(),
        );
        let mut notices = host.notices.subscribe();
        let recorder = host.sessions.recorder(&"default".into(), &"ta-1".into());
        let params = ApprovalParams {
            turn: "tu-1".into(),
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
        let waiting =
            tokio::spawn(async move { recorder.request::<ApprovalRequest>(&params).await });
        let first: Value = serde_json::from_str(&notices.recv().await.unwrap()).unwrap();
        assert_eq!(first["routing"].get("client"), None);

        let read = json!({
            "version": 1,
            "routing": {"tenant": "default", "daemon": "d-1", "thread": "ta-1", "kind": "thread/read", "client": "cl-late", "request": 7},
            "payload": {"jsonrpc": "2.0", "id": 7, "method": "thread/read"},
        });
        let answer = parse(answer(Arc::clone(&host), read.to_string()).await);
        assert_eq!(answer["payload"]["result"]["id"], "ta-1", "{answer}");
        let again: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
        assert_eq!(again["payload"], first["payload"]);
        assert_eq!(again["routing"]["client"], "cl-late");
        assert_eq!(again["routing"]["request"], first["routing"]["request"]);
        waiting.abort();
    }

    #[test]
    fn a_registered_repository_is_answered_and_listed() {
        let temp = TempDir::new();
        let git = temp.repository("lib", "git", &["init", "-q"]);
        let path = git.to_str().unwrap();
        let register = routed(
            "repository/register",
            json!({"jsonrpc": "2.0", "id": 7, "method": "repository/register", "params": {"path": path}}),
        );
        let answer = parse(answer_in(&temp, register));
        assert_eq!(answer["routing"]["kind"], "repository/register");
        let repository = &answer["payload"]["result"];
        assert_eq!(repository["path"], path, "{answer}");
        assert_eq!(repository["vcs"], "git", "{answer}");

        let list = routed(
            "repository/list",
            json!({"jsonrpc": "2.0", "id": 7, "method": "repository/list"}),
        );
        let answer = parse(answer_in(&temp, list));
        assert_eq!(
            answer["payload"]["result"],
            json!({"repositories": [repository]})
        );
    }

    #[test]
    fn a_refused_repository_and_bad_params_are_errors() {
        let temp = TempDir::new();
        let empty = temp.dir("empty");
        let register = |params: Value| {
            routed(
                "repository/register",
                json!({"jsonrpc": "2.0", "id": 7, "method": "repository/register", "params": params}),
            )
        };
        let answer = parse(answer_in(
            &temp,
            register(json!({"path": empty.to_str().unwrap()})),
        ));
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::REPOSITORY_REFUSED
        );
        for params in [json!({}), json!(["/srv/app"])] {
            let answer = parse(answer_in(&temp, register(params)));
            assert_eq!(
                answer["payload"]["error"]["code"],
                error_code::INVALID_PARAMS
            );
        }
    }

    #[test]
    fn workspace_requests_are_answered() {
        let temp = TempDir::new();
        let request = |method: &str, params: Value| {
            routed(
                method,
                json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
            )
        };
        let create = json!({"task": "ta-1", "repository": "re-unknown"});
        let answer = parse(answer_in(&temp, request("workspace/create", create)));
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::INVALID_PARAMS
        );
        let answer = parse(answer_in(
            &temp,
            request("workspace/remove", json!({"task": "ta-1"})),
        ));
        assert_eq!(answer["payload"]["result"], json!({"removed": false}));
        let answer = parse(answer_in(
            &temp,
            request("workspace/diff", json!({"task": "ta-1"})),
        ));
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::WORKSPACE_REFUSED
        );
    }

    #[test]
    fn review_drafts_outlive_the_host_and_a_refused_submit_keeps_them() {
        let temp = TempDir::new();
        let request = |method: &str, params: Value| {
            routed(
                method,
                json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
            )
        };
        let comments = json!([{"path": "src/lib.rs", "start": 3, "end": 3, "text": "Why?"}]);
        let saved = parse(answer_in(
            &temp,
            request(
                "review/save",
                json!({"task": "ta-1", "revision": 0, "comments": comments}),
            ),
        ));
        let review = json!({"task": "ta-1", "revision": 1, "comments": comments});
        assert_eq!(saved["payload"]["result"], review, "{saved}");
        let read = parse(answer_in(
            &temp,
            request("review/read", json!({"task": "ta-1"})),
        ));
        assert_eq!(read["payload"]["result"], review);
        let stale = parse(answer_in(
            &temp,
            request("review/submit", json!({"task": "ta-1", "revision": 0})),
        ));
        assert_eq!(stale["payload"]["error"]["code"], error_code::REVIEW_STALE);
        assert_eq!(stale["payload"]["error"]["data"], review);
        let refused = parse(answer_in(
            &temp,
            request(
                "review/submit",
                json!({"task": "ta-1", "revision": 1, "agent": "claude"}),
            ),
        ));
        assert_eq!(
            refused["payload"]["error"]["code"],
            error_code::ENVIRONMENT_REFUSED,
            "{refused}"
        );
        let read = parse(answer_in(
            &temp,
            request("review/read", json!({"task": "ta-1"})),
        ));
        assert_eq!(read["payload"]["result"], review);
        let archived = routed(
            "task/archived",
            json!({"jsonrpc": "2.0", "method": "task/archived", "params": {"task": "ta-1"}}),
        );
        assert_eq!(answer_in(&temp, archived), None);
        let read = parse(answer_in(
            &temp,
            request("review/read", json!({"task": "ta-1"})),
        ));
        assert_eq!(
            read["payload"]["result"],
            json!({"task": "ta-1", "revision": 0, "comments": []})
        );
    }

    #[test]
    fn environment_requests_need_a_task_with_a_workspace() {
        let temp = TempDir::new();
        let request = |method: &str, params: Value| {
            routed(
                method,
                json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
            )
        };
        let resolve = request("environment/resolve", json!({"task": "ta-1"}));
        let approve = request(
            "envrc/approve",
            json!({"task": "ta-1", "sha256": "0".repeat(64)}),
        );
        for text in [resolve, approve] {
            let answer = parse(answer_in(&temp, text));
            let error = &answer["payload"]["error"];
            assert_eq!(error["code"], error_code::ENVIRONMENT_REFUSED, "{answer}");
            assert_eq!(
                error["message"],
                "the task ta-1 has no workspace on this daemon"
            );
        }
        let answer = parse(answer_in(
            &temp,
            request("envrc/approve", json!({"task": "ta-1"})),
        ));
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::INVALID_PARAMS
        );
        // A refusal before any source records nothing.
        let answer = parse(answer_in(&temp, request("environment/list", json!({}))));
        assert_eq!(answer["payload"]["result"], json!({"environments": []}));
    }

    #[test]
    fn a_build_status_goes_to_every_client_of_the_tenant() {
        let temp = TempDir::new();
        let host = Host::load(
            &temp.0.join("state"),
            Tools::default(),
            landing::Config::default(),
        )
        .unwrap();
        let mut notices = host.notices.subscribe();
        let request: Envelope = serde_json::from_str(&routed(
            "environment/resolve",
            json!({"jsonrpc": "2.0", "id": 7, "method": "environment/resolve"}),
        ))
        .unwrap();
        let status = EnvironmentStatus {
            task: "ta-1".into(),
            source: angelia_protocol::environment::EnvironmentSource::Flake,
            state: angelia_protocol::environment::EnvironmentState::Building,
            shell: "devShells.x86_64-linux.default".into(),
            log: vec!["evaluating flake".into()],
            error: None,
        };
        host.environment_status(&request.routing, &status);
        let notice: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
        assert_eq!(
            notice["routing"],
            json!({"tenant": "default", "daemon": "d-1", "kind": "environment/status"})
        );
        assert_eq!(notice["payload"]["method"], "environment/status");
        assert_eq!(
            notice["payload"]["params"]["log"],
            json!(["evaluating flake"])
        );
        // The build stands as the task's record until its outcome.
        let host = Arc::new(host);
        let list = routed(
            "environment/list",
            json!({"jsonrpc": "2.0", "id": 7, "method": "environment/list"}),
        );
        let answer = parse(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(answer(host, list)),
        );
        assert_eq!(
            answer["payload"]["result"]["environments"],
            json!([{
                "task": "ta-1",
                "phase": "building",
                "source": "flake",
                "shell": "devShells.x86_64-linux.default",
                "log": ["evaluating flake"],
            }])
        );
    }

    #[test]
    fn a_pending_approval_reaches_the_tenant_and_outlives_a_restart() {
        let temp = TempDir::new();
        let git = temp.repository("lib", "git", &["init", "-q"]);
        std::fs::write(git.join(".envrc"), "export GREETING=hello\n").unwrap();
        for args in [
            &["add", ".envrc"][..],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "-m",
                "envrc",
            ],
        ] {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&git)
                .env("HOME", &temp.0)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let state = temp.0.join("state");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let call = |host: &Arc<Host>, method: &str, params: Value| {
            let text = routed(
                method,
                json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
            );
            parse(runtime.block_on(answer(host.clone(), text)))
        };

        let host =
            Arc::new(Host::load(&state, Tools::default(), landing::Config::default()).unwrap());
        let mut notices = host.notices.subscribe();
        let path = git.to_str().unwrap();
        let repository = call(&host, "repository/register", json!({"path": path}));
        let repository = repository["payload"]["result"]["id"].clone();
        let created = call(
            &host,
            "workspace/create",
            json!({"task": "ta-1", "repository": repository}),
        );
        assert!(
            created["payload"]["result"]["path"].is_string(),
            "{created}"
        );
        let refused = call(&host, "environment/resolve", json!({"task": "ta-1"}));
        let error = &refused["payload"]["error"];
        assert_eq!(error["code"], error_code::ENVRC_UNAPPROVED, "{refused}");

        let changed: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
        assert_eq!(
            changed["routing"],
            json!({"tenant": "default", "daemon": "d-1", "kind": "environment/changed"})
        );
        let record = &changed["payload"]["params"];
        assert_eq!(record["phase"], "approval", "{changed}");
        assert_eq!(record["approval"]["sha256"], error["data"]["sha256"]);
        let listed = call(&host, "environment/list", json!({}));
        assert_eq!(
            listed["payload"]["result"]["environments"],
            json!([record.clone()])
        );

        let restarted =
            Arc::new(Host::load(&state, Tools::default(), landing::Config::default()).unwrap());
        let listed = call(&restarted, "environment/list", json!({}));
        assert_eq!(
            listed["payload"]["result"]["environments"],
            json!([record.clone()])
        );
        let removed = call(
            &restarted,
            "workspace/remove",
            json!({"task": "ta-1", "force": true}),
        );
        assert_eq!(removed["payload"]["result"], json!({"removed": true}));
        let listed = call(&restarted, "environment/list", json!({}));
        assert_eq!(listed["payload"]["result"], json!({"environments": []}));
    }

    #[test]
    fn notifications_responses_and_other_text_get_no_answer() {
        let temp = TempDir::new();
        for text in [
            routed(
                "approval/request",
                json!({"jsonrpc": "2.0", "id": "a1", "result": {}}),
            ),
            routed(
                "item/delta",
                json!({"jsonrpc": "2.0", "method": "item/delta"}),
            ),
            // The archive of a task without an agent stops nothing.
            routed(
                "task/archived",
                json!({"jsonrpc": "2.0", "method": "task/archived", "params": {"task": "ta-1"}}),
            ),
            "not json".to_owned(),
        ] {
            assert_eq!(answer_in(&temp, text.clone()), None, "{text}");
        }
    }
}
