//! Signing requests for a git workspace in a temporary repository, with the
//! temporary directory as the home directory. A key made for each test
//! signs, and its public key is the signers file.

use std::path::Path;
use std::process::Command;

use angelia_protocol::repository::Repository;
use angelia_protocol::workspace::{Whitespace, WorkspaceDiffParams};
use serde_json::{Value, json};

use super::*;
use crate::landing::tests::Signer;
use crate::repository::Tools;
use crate::repository::tests::TempDir;

const SIGNATURE: &str =
    "-----BEGIN PGP SIGNATURE-----\n\niQEzBAABCAAdFiEE\n=abcd\n-----END PGP SIGNATURE-----\n";

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct Fixture {
    signer: Signer,
    _temp: TempDir,
    registry: Registry,
    workspaces: Workspaces,
    signings: Signings,
    sent: broadcast::Receiver<String>,
    tree: String,
    base: String,
}

impl Fixture {
    /// A git repository with one commit and the workspace of `ta-1`, which
    /// changes one file.
    fn new() -> Self {
        let temp = TempDir::new();
        std::fs::write(
            temp.0.join(".gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.com\n",
        )
        .unwrap();
        let state = temp.0.join("state");
        let tools = Tools {
            home: Some(temp.0.clone()),
            ..Tools::default()
        };
        let registry = Registry::load(&state, tools).unwrap();
        let workspaces = Workspaces::load(&state).unwrap();
        let dir = temp.dir("lib");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "--all"],
            &["commit", "-q", "-m", "one"],
        ] {
            run(&temp, &dir, args);
        }
        let repository: Repository =
            block_on(registry.register(dir.to_str().unwrap(), None)).unwrap();
        let workspace =
            block_on(workspaces.create(&registry, &"ta-1".into(), &repository.id)).unwrap();
        std::fs::write(Path::new(&workspace.path).join("a.txt"), "two\n").unwrap();
        let diff = WorkspaceDiffParams {
            task: "ta-1".into(),
            tree: None,
            offset: 0,
            limit: None,
            whitespace: Whitespace::Show,
        };
        let tree = block_on(workspaces.diff(&registry, &diff)).unwrap().tree;
        let notices = broadcast::channel(16).0;
        let sent = notices.subscribe();
        let signer = Signer::new("reviewer@example.com");
        let config = landing::Config {
            signers: Some(signer.public.clone()),
            ..landing::Config::default()
        };
        Self {
            signer,
            _temp: temp,
            registry,
            workspaces,
            signings: Signings::new(notices, state, config),
            sent,
            tree,
            base: workspace.base,
        }
    }

    fn params(&self, target: &str) -> LandingStartParams {
        let person = CommitPerson {
            name: "Reviewer".into(),
            email: "reviewer@example.com".into(),
            seconds: 1_798_000_000,
            offset: 3600,
        };
        LandingStartParams {
            task: "ta-1".into(),
            tree: self.tree.clone(),
            target: target.into(),
            parent: self.base.clone(),
            author: person.clone(),
            committer: person,
            message: "Land the task.\n".into(),
        }
    }

    fn start(&self, target: &str) -> Result<SigningBinding, ErrorObject> {
        self.start_with(self.params(target))
    }

    fn start_with(&self, params: LandingStartParams) -> Result<SigningBinding, ErrorObject> {
        let routing = Routing {
            daemon: Some("d-1".into()),
            client: Some("cl-1".into()),
            request: Some(Id::Number(7)),
            ..Routing::new("default".into(), "landing/start")
        };
        block_on(
            self.signings
                .start(&self.registry, &self.workspaces, &routing, params),
        )
    }

    /// The next envelope the daemon sent, as JSON.
    fn sent(&mut self) -> Value {
        serde_json::from_str(&self.sent.try_recv().expect("a message was sent")).unwrap()
    }

    /// Answers the request `nonce` as a client would, with `outcome`.
    fn answer(&self, nonce: &str, request: Option<Id>, outcome: Outcome) {
        let routing = Routing {
            daemon: Some("d-1".into()),
            client: Some("cl-2".into()),
            request,
            ..Routing::new("default".into(), SigningRequest::NAME)
        };
        let response = Response {
            outcome,
            ..Response::result(nonce, Value::Null)
        };
        block_on(
            self.signings
                .answer(&self.registry, &self.workspaces, &routing, response),
        );
    }

    /// Answers the request of `binding` with the signer's signature over
    /// its payload while it is pending, and with a made-up one after.
    fn sign(&self, binding: &SigningBinding) {
        let pending = lock(&self.signings.pending)
            .get(&binding.nonce)
            .map(|held| held.landing.payload.clone());
        let signature = match pending {
            Some(payload) => self.signer.sign(&payload),
            None => SIGNATURE.to_owned(),
        };
        self.sign_with(binding, &signature);
    }

    fn sign_with(&self, binding: &SigningBinding, signature: &str) {
        let result = SigningResult {
            binding: binding.clone(),
            signature: signature.into(),
        };
        let nonce = binding.nonce.as_str();
        let outcome = Outcome::Result(serde_json::to_value(result).unwrap());
        self.answer(nonce, Some(Id::from(nonce)), outcome);
    }

    /// The outcome and reason of the next `signing/report`.
    fn report(&mut self) -> (String, Value) {
        let report = self.sent();
        assert_eq!(report["routing"]["kind"], "signing/report", "{report}");
        let params = &report["payload"]["params"];
        (
            params["outcome"].as_str().unwrap().to_owned(),
            params["reason"].clone(),
        )
    }

    /// The stop of the next `task/report`, which returns the task to `review`.
    fn stopped(&mut self) -> Value {
        let report = self.sent();
        assert_eq!(report["routing"]["kind"], "task/report", "{report}");
        let params = &report["payload"]["params"];
        assert_eq!(params["task"], "ta-1", "{report}");
        assert_eq!(params["state"], "review", "{report}");
        params["stopped"].clone()
    }
}

fn run(temp: &TempDir, dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", &temp.0)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

#[test]
fn a_request_carries_the_payload_under_its_nonce_to_every_native_client() {
    let mut fixture = Fixture::new();
    let binding = fixture.start("refs/heads/main").unwrap();
    assert_eq!(binding.nonce.len(), 32);
    assert!(binding.nonce.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(binding.tenant.as_str(), "default");
    assert_eq!(binding.task.as_str(), "ta-1");
    assert_eq!(binding.target, "refs/heads/main");
    assert_eq!(binding.parent, fixture.base);

    let request = fixture.sent();
    assert_eq!(
        request["routing"],
        json!({"tenant": "default", "daemon": "d-1", "kind": "signing/request", "request": binding.nonce})
    );
    let payload = &request["payload"];
    assert_eq!(payload["id"], binding.nonce);
    assert_eq!(payload["params"]["header"], "gpgsig");
    assert_eq!(
        payload["params"]["binding"],
        serde_json::to_value(&binding).unwrap()
    );
    let commit = payload["params"]["payload"].as_str().unwrap();
    let expected = format!(
        "tree {}\nparent {}\nauthor Reviewer <reviewer@example.com> 1798000000 +0100\ncommitter Reviewer <reviewer@example.com> 1798000000 +0100\n\nLand the task.\n",
        fixture.tree, fixture.base
    );
    assert_eq!(commit, expected);
    assert_eq!(
        payload["params"]["committer"],
        json!({"name": "Reviewer", "email": "reviewer@example.com", "seconds": 1_798_000_000, "offset": 3600})
    );
    // Each start draws a new nonce.
    let again = fixture.start("refs/heads/main").unwrap();
    assert_ne!(again.nonce, binding.nonce);
}

#[test]
fn the_first_answer_with_the_binding_is_signed_and_a_replay_is_rejected() {
    let mut fixture = Fixture::new();
    let binding = fixture.start("refs/heads/main").unwrap();
    fixture.sent();
    fixture.sign(&binding);
    assert_eq!(fixture.report(), ("signed".into(), Value::Null));
    // The task lands, and no other landing of it starts meanwhile.
    let report = fixture.sent();
    assert_eq!(
        report["routing"],
        json!({"tenant": "default", "daemon": "d-1", "kind": "task/report"})
    );
    assert_eq!(
        report["payload"]["params"],
        json!({"task": "ta-1", "state": "landing"})
    );
    assert!(lock(&fixture.signings.landing).contains(&binding.task));
    let error = fixture.start("refs/heads/main").unwrap_err();
    assert_eq!(error.code, error_code::WORKSPACE_REFUSED);

    fixture.sign(&binding);
    let (outcome, reason) = fixture.report();
    assert_eq!(outcome, "rejected");
    assert!(reason.as_str().unwrap().contains("not pending"), "{reason}");
}

#[test]
fn an_altered_binding_is_rejected_and_consumes_the_nonce() {
    let mut fixture = Fixture::new();
    let binding = fixture.start("refs/heads/main").unwrap();
    fixture.sent();
    let altered = [
        SigningBinding {
            target: "refs/heads/release".into(),
            ..binding.clone()
        },
        SigningBinding {
            parent: "0".repeat(40),
            ..binding.clone()
        },
        SigningBinding {
            repository: "re-other".into(),
            ..binding.clone()
        },
        SigningBinding {
            tenant: "acme".into(),
            ..binding.clone()
        },
    ];
    for altered in altered {
        let binding = fixture.start("refs/heads/main").unwrap();
        fixture.sent();
        fixture.sign(&SigningBinding {
            nonce: binding.nonce.clone(),
            ..altered
        });
        let (outcome, reason) = fixture.report();
        assert_eq!(outcome, "rejected");
        assert_eq!(
            reason, "the binding of the answer differs from the request",
            "{binding:?}"
        );
        assert_eq!(
            fixture.stopped(),
            json!({"code": "signature_rejected", "message": "the binding of the answer differs from the request"})
        );
        // The true answer comes too late.
        fixture.sign(&binding);
        assert_eq!(fixture.report().0, "rejected");
    }
    assert!(lock(&fixture.signings.landing).is_empty());
}

#[test]
fn a_good_signature_from_a_key_outside_the_signers_file_is_rejected() {
    let mut fixture = Fixture::new();
    let binding = fixture.start("refs/heads/main").unwrap();
    let request = fixture.sent();
    let payload = request["payload"]["params"]["payload"].as_str().unwrap();
    // A native client that answers first with its own key lands nothing.
    let intruder = Signer::new("intruder@example.com");
    fixture.sign_with(&binding, &intruder.sign(payload.as_bytes()));
    let (outcome, reason) = fixture.report();
    assert_eq!(outcome, "rejected");
    assert!(reason.as_str().unwrap().contains("not good"), "{reason}");
    let stopped = fixture.stopped();
    assert_eq!(stopped["code"], "signature_rejected");
    assert_eq!(stopped["message"], reason);
    assert!(fixture.sent.try_recv().is_err());
    assert!(lock(&fixture.signings.landing).is_empty());
    // The request was consumed, so the reviewer's own answer is too late.
    fixture.sign(&binding);
    assert_eq!(fixture.report().0, "rejected");
}

#[test]
fn a_committer_email_outside_the_signing_key_lands_nothing() {
    let mut fixture = Fixture::new();
    // A start whose committer email is a user ID of no listed key is
    // refused, and no request goes out.
    let mut params = fixture.params("refs/heads/main");
    params.committer.email = "stranger@example.com".into();
    let error = fixture.start_with(params).unwrap_err();
    assert_eq!(error.code, error_code::COMMITTER_REFUSED);
    assert!(error.message.contains("stranger@example.com"), "{error:?}");
    assert!(fixture.sent.try_recv().is_err());

    // A second listed key holds the email, so the start passes, and the
    // reviewer's signature is rejected since the reviewer's key lacks it.
    let other = Signer::new("other@example.com");
    let mut keys = std::fs::read(&fixture.signer.public).unwrap();
    keys.extend(std::fs::read(&other.public).unwrap());
    std::fs::write(&fixture.signer.public, keys).unwrap();
    let mut params = fixture.params("refs/heads/main");
    params.committer.email = "other@example.com".into();
    let binding = fixture.start_with(params).unwrap();
    let request = fixture.sent();
    assert_eq!(
        request["payload"]["params"]["committer"]["email"],
        "other@example.com"
    );
    fixture.sign(&binding);
    let (outcome, reason) = fixture.report();
    assert_eq!(outcome, "rejected");
    let reason = reason.as_str().unwrap();
    assert!(
        reason.contains("not a user ID of the signing key"),
        "{reason}"
    );
    assert!(reason.contains(&fixture.signer.fingerprint), "{reason}");
    assert_eq!(fixture.stopped()["message"], reason);
    assert!(fixture.sent.try_recv().is_err());
    assert!(lock(&fixture.signings.landing).is_empty());
}

#[test]
fn an_answer_must_name_its_nonce_in_the_routing_and_carry_a_signature() {
    let mut fixture = Fixture::new();
    type RequestOf = fn(&str) -> Option<Id>;
    let missing: RequestOf = |_| None;
    let other: RequestOf = |_| Some(Id::from("0".repeat(32)));
    let own: RequestOf = |nonce| Some(Id::from(nonce));
    let cases = [(missing, SIGNATURE), (other, SIGNATURE), (own, "\n")];
    for (request, signature) in cases {
        let binding = fixture.start("refs/heads/main").unwrap();
        fixture.sent();
        let request = request(&binding.nonce);
        let result = SigningResult {
            binding: binding.clone(),
            signature: signature.into(),
        };
        let outcome = Outcome::Result(serde_json::to_value(result).unwrap());
        fixture.answer(&binding.nonce, request, outcome);
        assert_eq!(fixture.report().0, "rejected");
        assert_eq!(fixture.stopped()["code"], "signature_rejected");
    }
}

#[test]
fn a_decline_ends_the_request_and_a_new_start_replaces_it() {
    let mut fixture = Fixture::new();
    let first = fixture.start("refs/heads/main").unwrap();
    fixture.sent();
    let second = fixture.start("refs/heads/main").unwrap();
    fixture.sent();
    fixture.sign(&first);
    assert_eq!(fixture.report().0, "rejected");

    let declined = Outcome::Error(ErrorObject::new(1, "the user declined"));
    let nonce = second.nonce.as_str();
    fixture.answer(nonce, Some(Id::from(nonce)), declined);
    assert_eq!(
        fixture.report(),
        ("declined".into(), json!("the user declined"))
    );
    assert_eq!(
        fixture.stopped(),
        json!({"code": "signing_declined", "message": "the user declined"})
    );
    fixture.sign(&second);
    assert_eq!(fixture.report().0, "rejected");

    // An answer that raced a landing of the same task reports no stop, since
    // that landing still runs.
    let third = fixture.start("refs/heads/main").unwrap();
    fixture.sent();
    lock(&fixture.signings.landing).insert(third.task.clone());
    let declined = Outcome::Error(ErrorObject::new(1, "the user declined"));
    let nonce = third.nonce.as_str();
    fixture.answer(nonce, Some(Id::from(nonce)), declined);
    assert_eq!(fixture.report().0, "declined");
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn a_target_must_be_a_branch_and_the_landing_must_build() {
    let mut fixture = Fixture::new();
    for target in ["main", "refs/heads/", "refs/tags/v1", "refs/heads/a..b"] {
        let error = fixture.start(target).unwrap_err();
        assert_eq!(error.code, error_code::INVALID_PARAMS, "{target}");
    }
    let routing = Routing::new("default".into(), "landing/start");
    let mut params = fixture.params("refs/heads/main");
    params.tree = "0".repeat(40);
    let error = block_on(fixture.signings.start(
        &fixture.registry,
        &fixture.workspaces,
        &routing,
        params,
    ))
    .unwrap_err();
    assert_eq!(error.code, error_code::INVALID_PARAMS);
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn a_target_read_names_a_branch_of_a_workspace_with_a_remote() {
    let fixture = Fixture::new();
    let read = |task: &str, branch: Option<&str>| {
        let params = LandingTargetParams {
            task: task.into(),
            target: branch.map(str::to_owned),
        };
        block_on(target(&fixture.registry, &fixture.workspaces, params)).unwrap_err()
    };
    let invalid = read("ta-1", Some("main"));
    assert_eq!(invalid.code, error_code::INVALID_PARAMS);
    assert!(invalid.message.contains("`main`"), "{}", invalid.message);
    let unknown = read("ta-2", None);
    assert_eq!(unknown.code, error_code::INVALID_PARAMS);
    assert!(
        unknown.message.contains("ta-2 has no workspace"),
        "{}",
        unknown.message
    );
    // The repository of the fixture has no `origin`.
    let remote = read("ta-1", Some("refs/heads/main"));
    assert_eq!(remote.code, error_code::WORKSPACE_REFUSED);
    assert!(remote.message.contains("origin"), "{}", remote.message);
}
