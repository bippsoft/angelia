//! The signing requests of a landing, under ADR 0020 and ADR 0072.
//!
//! `landing/start` builds the landing commit of ADR 0067 and binds a new
//! signing request to a nonce, the tenant, the repository, the task, the
//! target ref and the expected parent. The daemon sends the request as
//! `signing/request` with the nonce as its JSON-RPC id and as
//! `routing.request`, and without `routing.client`, so the coordinator
//! passes it to the native clients of the tenant. A task has one pending
//! request at a time, and a new start replaces it.
//!
//! The first answer that names a pending nonce consumes it. An answer is
//! accepted only when its id and `routing.request` name the nonce, its
//! tenant is the binding's, it repeats the binding unchanged, and its
//! signature fits a commit header. Any other answer, and any answer to a
//! nonce that is not pending, is rejected. A request expires after
//! [`LIFETIME`]. Each answer ends in a `signing/report` to the coordinator,
//! which writes the outcome to the audit log. The daemon never holds a
//! signing key.
//!
//! Under ADR 0076 an answer that passes these checks is accepted only when
//! its signature verifies against a key of the host's `--signers-file` and
//! the committer email is a user ID of that key. `landing/start` refuses a
//! committer email that is a user ID of no key in the file with
//! `COMMITTER_REFUSED`, and `signing/request` names the committer, so a
//! client can warn before it signs with a key that lacks the email.
//! The daemon then reports the task as `landing` and lands the signed
//! commit in the background with [`landing::run`]. The task moves on to
//! `landed` once the target holds the commit, or back to `review` when the
//! landing stops. The report of a stop carries its code and message under
//! ADR 0085, and so does a report of `review` after an answer that was
//! rejected or declined. A task has one landing at a time, and
//! `landing/start` is refused while it runs. A failed `jj git import` after
//! the target moved leaves the task `landed`, and `landing/start` and the
//! next landing on the repository run the import again.
//!
//! [`target`] answers `landing/target` of ADR 0090 with the branch a
//! landing fast-forwards and its tip on `origin`, which the client names as
//! the parent of `landing/start`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use angelia_protocol::agent::{TaskLanded, TaskReport};
use angelia_protocol::method::{
    NotificationMethod as _, RequestMethod as _, SigningReportNotice, SigningRequest,
    TaskReportNotice,
};
use angelia_protocol::signing::{
    CommitPerson, LandingStartParams, LandingTarget, LandingTargetParams, SignatureHeader,
    SigningBinding, SigningOutcome, SigningReport, SigningRequestParams, SigningResult,
};
use angelia_protocol::task::{LandingStopCode, LandingStopped, TaskId, TaskState};
use angelia_protocol::{
    Envelope, ErrorObject, Id, Message, Outcome, Response, Routing, error_code,
};
use tokio::sync::broadcast;

use crate::landing::{self, Job};
use crate::repository::Registry;
use crate::workspace::Workspaces;
use crate::workspace::landing::{self as commit, LandingCommit, LandingParams, Person};

/// How long a signing request waits for its answer.
pub const LIFETIME: Duration = Duration::from_secs(15 * 60);

/// How long `git check-ref-format` may take.
const REF_TIMEOUT: Duration = Duration::from_secs(30);

/// The signing requests of this daemon and the landings they started.
pub struct Signings {
    pending: Mutex<HashMap<String, Pending>>,
    /// The tasks whose landing runs.
    landing: Arc<Mutex<HashSet<TaskId>>>,
    /// The repositories whose import a landing left owed.
    imports: landing::Imports,
    /// The connection to the coordinator, as in [`crate::rpc::Host`].
    notices: broadcast::Sender<String>,
    /// The state directory, which holds the scratch files of a landing.
    state: PathBuf,
    config: landing::Config,
}

struct Pending {
    binding: SigningBinding,
    landing: LandingCommit,
    /// The committer email, which must be a user ID of the signing key.
    committer: String,
    sent: Instant,
}

/// An answer that passed every check but the signature's.
struct Accepted {
    binding: SigningBinding,
    landing: LandingCommit,
    committer: String,
    signature: String,
    /// The bytes of the signed commit object.
    commit: Vec<u8>,
}

/// How a signing request ended, with the reason for a decline or a
/// rejection.
type Ended = (SigningOutcome, Option<String>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Signings {
    pub fn new(
        notices: broadcast::Sender<String>,
        state: PathBuf,
        config: landing::Config,
    ) -> Self {
        Self {
            pending: Mutex::default(),
            landing: Arc::default(),
            imports: landing::Imports::default(),
            notices,
            state,
            config,
        }
    }

    /// Builds the landing commit of `params.task`, sends its signing
    /// request under the tenant and daemon of `routing`, and returns the
    /// binding.
    pub async fn start(
        &self,
        registry: &Registry,
        workspaces: &Workspaces,
        routing: &Routing,
        params: LandingStartParams,
    ) -> Result<SigningBinding, ErrorObject> {
        let refused = |message: String| ErrorObject::new(error_code::INVALID_PARAMS, message);
        if lock(&self.landing).contains(&params.task) {
            return Err(ErrorObject::new(
                error_code::WORKSPACE_REFUSED,
                format!("the task {} is landing already", params.task),
            ));
        }
        check_target(registry, &params.target).await?;
        let committer = params.committer.clone();
        if let Some(signers) = self.config.signers.as_deref() {
            landing::identity::check_committer(
                registry.tools(),
                &self.state,
                signers,
                &committer.email,
            )
            .await
            .map_err(|reason| ErrorObject::new(error_code::COMMITTER_REFUSED, reason))?;
        }
        let landing_params = LandingParams {
            task: params.task.clone(),
            tree: params.tree,
            parent: params.parent,
            author: person(params.author),
            committer: person(params.committer),
            message: params.message,
        };
        let landing = workspaces
            .landing(registry, &landing_params)
            .await
            .map_err(|error| error.to_error_object())?;
        let workspace = workspaces
            .get(&params.task)
            .await
            .ok_or_else(|| refused(format!("the task {} has no workspace", params.task)))?;
        if let Some(repository) = registry.get(&workspace.repository) {
            (self.imports)
                .settle(registry.tools(), &repository.path)
                .await;
        }
        let tree = landing.tree();
        let binding = SigningBinding {
            nonce: nonce()?,
            tenant: routing.tenant.clone(),
            repository: workspace.repository,
            task: params.task,
            target: params.target,
            parent: landing.parent(),
        };
        let request = SigningRequestParams {
            binding: binding.clone(),
            header: match landing.header {
                commit::SignatureHeader::Gpgsig => SignatureHeader::Gpgsig,
                commit::SignatureHeader::GpgsigSha256 => SignatureHeader::GpgsigSha256,
            },
            payload: String::from_utf8(landing.payload.clone()).map_err(|_| {
                ErrorObject::new(error_code::INTERNAL_ERROR, "the payload is not UTF-8")
            })?,
            committer: committer.clone(),
        };
        let frame = SigningRequest::request(binding.nonce.as_str(), &request)
            .map_err(|error| ErrorObject::new(error_code::INTERNAL_ERROR, error.to_string()))?;
        let routing = Routing {
            daemon: routing.daemon.clone(),
            request: Some(Id::from(binding.nonce.as_str())),
            ..Routing::new(routing.tenant.clone(), SigningRequest::NAME)
        };
        {
            let mut pending = lock(&self.pending);
            pending.retain(|_, held| {
                held.binding.task != binding.task && held.sent.elapsed() < LIFETIME
            });
            pending.insert(
                binding.nonce.clone(),
                Pending {
                    binding: binding.clone(),
                    landing,
                    committer: committer.email,
                    sent: Instant::now(),
                },
            );
        }
        self.send(routing, Message::Request(frame));
        println!(
            "Sent the signing request {} for task {} with the tree {} onto {} of {}.",
            binding.nonce, binding.task, tree, binding.parent, binding.target
        );
        Ok(binding)
    }

    /// Judges the answer `response` to a `signing/request` under `routing`,
    /// reports the outcome, and lands an accepted commit.
    pub async fn answer(
        &self,
        registry: &Registry,
        workspaces: &Workspaces,
        routing: &Routing,
        response: Response,
    ) {
        let Some(Id::String(nonce)) = response.id else {
            eprintln!("Ignored an answer to a signing request without a nonce.");
            return;
        };
        let held = lock(&self.pending)
            .remove(&nonce)
            .filter(|held| held.sent.elapsed() < LIFETIME);
        let task = held.as_ref().map(|held| held.binding.task.clone());
        let judged = match held {
            None => Err(rejected(
                "the nonce is not pending, since it was answered, replaced, expired or never sent",
            )),
            Some(held) => judge(routing, &nonce, held, response.outcome),
        };
        let (outcome, reason, accepted) = match judged {
            Ok(accepted) => {
                let signers = self.config.signers.as_deref();
                let payload = &accepted.landing.payload;
                match landing::verify(
                    registry.tools(),
                    &self.state,
                    signers,
                    payload,
                    &accepted.signature,
                    &accepted.committer,
                )
                .await
                {
                    Ok(signer) => (SigningOutcome::Signed, None, Some((accepted, signer))),
                    Err(reason) => (SigningOutcome::Rejected, Some(reason), None),
                }
            }
            Err((outcome, reason)) => (outcome, reason, None),
        };
        match &reason {
            Some(reason) => println!("The signing request {nonce} is {outcome:?}: {reason}."),
            None => println!("The signing request {nonce} is {outcome:?}."),
        }
        let stop = task.map(|task| (task, reason.clone()));
        let report = SigningReport {
            nonce,
            outcome,
            reason,
        };
        if let Ok(frame) = SigningReportNotice::notification(&report) {
            let routing = Routing {
                daemon: routing.daemon.clone(),
                ..Routing::new(routing.tenant.clone(), SigningReportNotice::NAME)
            };
            self.send(routing, Message::Notification(frame));
        }
        if let Some((task, reason)) = stop {
            self.stopped(routing, &task, outcome, reason.as_deref());
        }
        if let Some((accepted, signer)) = accepted {
            self.land(registry, workspaces, routing, accepted, signer)
                .await;
        }
    }

    /// Reports the task of `accepted` as landing and lands its commit in
    /// the background.
    async fn land(
        &self,
        registry: &Registry,
        workspaces: &Workspaces,
        routing: &Routing,
        accepted: Accepted,
        signer: String,
    ) {
        let binding = accepted.binding;
        let task = binding.task.clone();
        let workspace = workspaces.get(&task).await;
        let repository = registry.get(&binding.repository);
        let routing = Routing {
            daemon: routing.daemon.clone(),
            ..Routing::new(routing.tenant.clone(), TaskReportNotice::NAME)
        };
        let (Some(workspace), Some(repository)) = (workspace, repository) else {
            let reason = format!("the task {task} lost its workspace or repository");
            eprintln!("The landing of task {task} stopped: {reason}.");
            let stopped = landing::stop(LandingStopCode::Failed, &reason);
            let state = TaskState::Review;
            report_task(&self.notices, &routing, &task, state, None, Some(stopped));
            return;
        };
        println!(
            "Landing task {task} with the signature of the key {signer} onto {} of {}.",
            binding.parent, binding.target
        );
        // A start that raced an answer under verification may have sent a
        // second request, and its answer lands nothing while this runs.
        if !lock(&self.landing).insert(task.clone()) {
            eprintln!("The task {task} is landing already, so this answer lands nothing.");
            return;
        }
        report_task(
            &self.notices,
            &routing,
            &task,
            TaskState::Landing,
            None,
            None,
        );
        let job = Job {
            tools: registry.tools().clone(),
            state: self.state.clone(),
            root: repository.path,
            vcs: workspace.vcs,
            binding,
            commit: accepted.commit,
            summary: accepted.landing.summary(),
            signer,
            timing: self.config.timing,
        };
        let forge = self.config.forge.clone();
        let landing = Arc::clone(&self.landing);
        let imports = self.imports.clone();
        let notices = self.notices.clone();
        tokio::spawn(async move {
            let report = landing::land(&job, forge, &imports).await;
            lock(&landing).remove(&task);
            send_report(&notices, &routing, &report);
        });
    }

    /// Reports the landing of `task` as stopped when its signing request
    /// ended in `outcome` without a signature that verified. A task whose
    /// landing runs keeps it, since this answer lands nothing.
    fn stopped(
        &self,
        routing: &Routing,
        task: &TaskId,
        outcome: SigningOutcome,
        reason: Option<&str>,
    ) {
        let code = match outcome {
            SigningOutcome::Signed => return,
            SigningOutcome::Declined => LandingStopCode::SigningDeclined,
            SigningOutcome::Rejected => LandingStopCode::SignatureRejected,
        };
        if lock(&self.landing).contains(task) {
            return;
        }
        let routing = Routing {
            daemon: routing.daemon.clone(),
            ..Routing::new(routing.tenant.clone(), TaskReportNotice::NAME)
        };
        let stopped = landing::stop(code, reason.unwrap_or(""));
        report_task(
            &self.notices,
            &routing,
            task,
            TaskState::Review,
            None,
            Some(stopped),
        );
    }

    fn send(&self, routing: Routing, message: Message) {
        send(&self.notices, routing, &message);
    }
}

fn send(notices: &broadcast::Sender<String>, routing: Routing, message: &Message) {
    let text = Envelope::new(routing, message)
        .ok()
        .and_then(|envelope| serde_json::to_string(&envelope).ok());
    if let Some(text) = text {
        // No receiver means no connection is open, and the message is lost.
        let _ = notices.send(text);
    }
}

/// Sends `task/report` for `task` in `state` under `routing`, with what
/// landed for a report of `landed` and why a landing stopped for a report of
/// `review` that ends one.
fn report_task(
    notices: &broadcast::Sender<String>,
    routing: &Routing,
    task: &TaskId,
    state: TaskState,
    landed: Option<TaskLanded>,
    stopped: Option<LandingStopped>,
) {
    let report = TaskReport {
        task: task.clone(),
        state,
        landed,
        stopped,
    };
    send_report(notices, routing, &report);
}

/// Sends `report` as `task/report` under `routing`.
fn send_report(notices: &broadcast::Sender<String>, routing: &Routing, report: &TaskReport) {
    if let Ok(frame) = TaskReportNotice::notification(report) {
        send(notices, routing.clone(), &Message::Notification(frame));
    }
}

/// Refuses a target that is not the full name of a branch under
/// `refs/heads/`, by `git check-ref-format`, as invalid params.
async fn check_target(registry: &Registry, target: &str) -> Result<(), ErrorObject> {
    let branch = target.strip_prefix("refs/heads/").unwrap_or("");
    let format = ["check-ref-format", target];
    if branch.is_empty()
        || (registry.tools())
            .output_for("git", &format, &[], REF_TIMEOUT)
            .await
            .is_err()
    {
        return Err(ErrorObject::new(
            error_code::INVALID_PARAMS,
            format!("`{target}` is not the full name of a branch under `refs/heads/`"),
        ));
    }
    Ok(())
}

/// Reads the target of a landing of `params.task` and its tip on `origin`
/// for `landing/target` under ADR 0090. A target the remote does not hold,
/// and a remote that cannot be read, are refused with `WORKSPACE_REFUSED`.
pub async fn target(
    registry: &Registry,
    workspaces: &Workspaces,
    params: LandingTargetParams,
) -> Result<LandingTarget, ErrorObject> {
    if let Some(target) = params.target.as_deref() {
        check_target(registry, target).await?;
    }
    let workspace = workspaces.get(&params.task).await.ok_or_else(|| {
        ErrorObject::new(
            error_code::INVALID_PARAMS,
            format!("the task {} has no workspace", params.task),
        )
    })?;
    let repository = registry.get(&workspace.repository).ok_or_else(|| {
        ErrorObject::new(
            error_code::WORKSPACE_REFUSED,
            format!("the repository {} is not registered", workspace.repository),
        )
    })?;
    let refused = |reason: String| ErrorObject::new(error_code::WORKSPACE_REFUSED, reason);
    let (target, parent) =
        landing::target_tip(registry.tools(), &repository.path, params.target.as_deref())
            .await
            .map_err(refused)?;
    check_target(registry, &target).await?;
    Ok(LandingTarget { target, parent })
}

/// Judges the answer `outcome` to the request `held` under `routing`, short
/// of verifying its signature.
fn judge(
    routing: &Routing,
    nonce: &str,
    held: Pending,
    outcome: Outcome,
) -> Result<Accepted, Ended> {
    if routing.request != Some(Id::from(nonce)) {
        return Err(rejected("`routing.request` does not name the nonce"));
    }
    if routing.tenant != held.binding.tenant {
        return Err(rejected("the answer comes from another tenant"));
    }
    let value = match outcome {
        Outcome::Error(error) => return Err((SigningOutcome::Declined, Some(error.message))),
        Outcome::Result(value) => value,
    };
    let result: SigningResult = serde_json::from_value(value)
        .map_err(|error| rejected(&format!("the result does not decode: {error}")))?;
    if result.binding != held.binding {
        return Err(rejected(
            "the binding of the answer differs from the request",
        ));
    }
    let commit = (held.landing)
        .signed(&result.signature)
        .map_err(|error| rejected(&error.to_string()))?;
    Ok(Accepted {
        binding: held.binding,
        landing: held.landing,
        committer: held.committer,
        signature: result.signature,
        commit,
    })
}

fn rejected(reason: &str) -> Ended {
    (SigningOutcome::Rejected, Some(reason.to_owned()))
}

fn person(person: CommitPerson) -> Person {
    Person {
        name: person.name,
        email: person.email,
        seconds: person.seconds,
        offset: person.offset,
    }
}

/// 128 random bits as 32 lowercase hexadecimal digits.
fn nonce() -> Result<String, ErrorObject> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        ErrorObject::new(
            error_code::INTERNAL_ERROR,
            format!("no random nonce: {error}"),
        )
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests;
