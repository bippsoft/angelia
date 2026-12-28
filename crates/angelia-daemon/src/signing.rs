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
//! which writes the outcome to the audit log. The daemon keeps the signed
//! commit of an accepted answer for the push of issue #47, and it never
//! holds a signing key.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use angelia_protocol::method::{
    NotificationMethod as _, RequestMethod as _, SigningReportNotice, SigningRequest,
};
use angelia_protocol::signing::{
    CommitPerson, LandingStartParams, SignatureHeader, SigningBinding, SigningOutcome,
    SigningReport, SigningRequestParams, SigningResult,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::{
    Envelope, ErrorObject, Id, Message, Outcome, Response, Routing, error_code,
};
use tokio::sync::broadcast;

use crate::repository::Registry;
use crate::workspace::Workspaces;
use crate::workspace::landing::{self, LandingCommit, LandingParams, Person};

/// How long a signing request waits for its answer.
pub const LIFETIME: Duration = Duration::from_secs(15 * 60);

/// How long `git check-ref-format` may take.
const REF_TIMEOUT: Duration = Duration::from_secs(30);

/// The signing requests of this daemon and the commits signed for them.
pub struct Signings {
    pending: Mutex<HashMap<String, Pending>>,
    signed: Mutex<HashMap<TaskId, Signed>>,
    /// The connection to the coordinator, as in [`crate::rpc::Host`].
    notices: broadcast::Sender<String>,
}

struct Pending {
    binding: SigningBinding,
    landing: LandingCommit,
    sent: Instant,
}

/// A landing commit with the signature of an accepted answer.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "issue #47 writes, verifies and pushes the signed commit"
    )
)]
pub struct Signed {
    pub binding: SigningBinding,
    /// The bytes of the signed commit object.
    pub commit: Vec<u8>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Signings {
    pub fn new(notices: broadcast::Sender<String>) -> Self {
        Self {
            pending: Mutex::default(),
            signed: Mutex::default(),
            notices,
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
        let branch = params.target.strip_prefix("refs/heads/").unwrap_or("");
        let format = ["check-ref-format", params.target.as_str()];
        if branch.is_empty()
            || (registry.tools())
                .output_for("git", &format, &[], REF_TIMEOUT)
                .await
                .is_err()
        {
            return Err(refused(format!(
                "`{}` is not the full name of a branch under `refs/heads/`",
                params.target
            )));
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
                landing::SignatureHeader::Gpgsig => SignatureHeader::Gpgsig,
                landing::SignatureHeader::GpgsigSha256 => SignatureHeader::GpgsigSha256,
            },
            payload: String::from_utf8(landing.payload.clone()).map_err(|_| {
                ErrorObject::new(error_code::INTERNAL_ERROR, "the payload is not UTF-8")
            })?,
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
                    sent: Instant::now(),
                },
            );
        }
        lock(&self.signed).remove(&binding.task);
        self.send(routing, Message::Request(frame));
        println!(
            "Sent the signing request {} for task {} with the tree {} onto {} of {}.",
            binding.nonce, binding.task, tree, binding.parent, binding.target
        );
        Ok(binding)
    }

    /// Judges the answer `response` to a `signing/request` under `routing`
    /// and reports the outcome.
    pub fn answer(&self, routing: &Routing, response: Response) {
        let Some(Id::String(nonce)) = response.id else {
            eprintln!("Ignored an answer to a signing request without a nonce.");
            return;
        };
        let held = lock(&self.pending)
            .remove(&nonce)
            .filter(|held| held.sent.elapsed() < LIFETIME);
        let (outcome, reason) = match held {
            None => rejected(
                "the nonce is not pending, since it was answered, replaced, expired or never sent",
            ),
            Some(held) => self.judge(routing, &nonce, held, response.outcome),
        };
        match &reason {
            Some(reason) => println!("The signing request {nonce} is {outcome:?}: {reason}."),
            None => println!("The signing request {nonce} is {outcome:?}."),
        }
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
    }

    fn judge(
        &self,
        routing: &Routing,
        nonce: &str,
        held: Pending,
        outcome: Outcome,
    ) -> (SigningOutcome, Option<String>) {
        if routing.request != Some(Id::from(nonce)) {
            return rejected("`routing.request` does not name the nonce");
        }
        if routing.tenant != held.binding.tenant {
            return rejected("the answer comes from another tenant");
        }
        let value = match outcome {
            Outcome::Error(error) => return (SigningOutcome::Declined, Some(error.message)),
            Outcome::Result(value) => value,
        };
        let result: SigningResult = match serde_json::from_value(value) {
            Ok(result) => result,
            Err(error) => return rejected(&format!("the result does not decode: {error}")),
        };
        if result.binding != held.binding {
            return rejected("the binding of the answer differs from the request");
        }
        match held.landing.signed(&result.signature) {
            Ok(commit) => {
                let signed = Signed {
                    binding: held.binding,
                    commit,
                };
                lock(&self.signed).insert(signed.binding.task.clone(), signed);
                (SigningOutcome::Signed, None)
            }
            Err(error) => rejected(&error.to_string()),
        }
    }

    fn send(&self, routing: Routing, message: Message) {
        let text = Envelope::new(routing, &message)
            .ok()
            .and_then(|envelope| serde_json::to_string(&envelope).ok());
        if let Some(text) = text {
            // No receiver means no connection is open, and the message is lost.
            let _ = self.notices.send(text);
        }
    }
}

fn rejected(reason: &str) -> (SigningOutcome, Option<String>) {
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
