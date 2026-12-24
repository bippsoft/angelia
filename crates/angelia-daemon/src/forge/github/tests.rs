//! The GitHub forge against a local stand-in for the REST API, which answers
//! each method and path with a recorded response and keeps every request.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::*;
use crate::forge::{TaskBranch, Verdict, verdict};

const SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Clone)]
struct Seen {
    target: String,
    authorization: String,
    api_version: String,
    body: Value,
}

/// A status, headers and a JSON body.
type Answer = (u16, Vec<(&'static str, &'static str)>, Value);

/// Answers keyed by `METHOD /path?query`, and the requests received.
#[derive(Default)]
struct StandIn {
    answers: HashMap<String, Answer>,
    seen: Mutex<Vec<Seen>>,
}

impl StandIn {
    fn on(mut self, target: &str, status: u16, body: Value) -> Self {
        self.answers
            .insert(target.to_owned(), (status, Vec::new(), body));
        self
    }

    fn on_with(mut self, target: &str, status: u16, header: (&'static str, &'static str)) -> Self {
        let body = json!({"message": "stand-in"});
        self.answers
            .insert(target.to_owned(), (status, vec![header], body));
        self
    }

    async fn answer(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let header = |name: &str| {
            request
                .headers()
                .get(name)
                .map_or_else(String::new, |value| {
                    value.to_str().unwrap_or_default().to_owned()
                })
        };
        let (authorization, api_version) =
            (header("authorization"), header("x-github-api-version"));
        let target = format!("{} {}", request.method(), request.uri());
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        self.seen.lock().unwrap().push(Seen {
            target: target.clone(),
            authorization,
            api_version,
            body,
        });
        let (status, headers, body) = self.answers.get(&target).cloned().unwrap_or_else(|| {
            (
                404,
                Vec::new(),
                json!({"message": format!("no answer for {target}")}),
            )
        });
        let mut response = Response::builder().status(status);
        for (name, value) in headers {
            response = response.header(name, value);
        }
        response
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap()
    }

    fn targets(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|seen| seen.target.clone())
            .collect()
    }
}

/// Serves `stand_in` on a loopback port and returns a client for it.
async fn serve(stand_in: StandIn) -> (GitHub, Arc<StandIn>) {
    angelia_tls::install_crypto_provider();
    let stand_in = Arc::new(stand_in);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = Arc::clone(&stand_in);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let server = Arc::clone(&server);
            tokio::spawn(async move {
                let service = service_fn(move |request| {
                    let server = Arc::clone(&server);
                    async move { Ok::<_, Infallible>(server.answer(request).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    let api = Url::parse(&format!("http://{address}/api/v3")).unwrap();
    let github = GitHub::new(api, SecretString::from("ghp_stand_in")).unwrap();
    (github, stand_in)
}

fn repo() -> Repository {
    Repository {
        path: "bippsoft/angelia".to_owned(),
    }
}

fn new_pull_request() -> NewPullRequest {
    NewPullRequest {
        head: TaskBranch::new("task-7").unwrap(),
        base: "main".to_owned(),
        title: "Add the forge.".to_owned(),
        body: "Landed by Angelia.".to_owned(),
    }
}

fn pull(number: u64, state: &str, merged_at: Value) -> Value {
    json!({
        "number": number,
        "html_url": format!("https://github.com/bippsoft/angelia/pull/{number}"),
        "state": state,
        "merged_at": merged_at,
        "head": {"sha": SHA, "ref": "angelia/task-7"},
    })
}

#[tokio::test]
async fn a_pull_request_opens_from_the_task_branch_with_the_token() {
    let answer = pull(12, "open", Value::Null);
    let (github, stand_in) =
        serve(StandIn::default().on("POST /api/v3/repos/bippsoft/angelia/pulls", 201, answer))
            .await;

    let opened = github
        .open_pull_request(&repo(), &new_pull_request())
        .await
        .unwrap();
    assert_eq!(opened.number, 12);
    assert_eq!(opened.state, PullRequestState::Open);
    assert_eq!(opened.head_sha, SHA);

    let seen = stand_in.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.authorization, "Bearer ghp_stand_in");
    assert_eq!(seen.api_version, "2022-11-28");
    assert_eq!(seen.body["head"], "angelia/task-7");
    assert_eq!(seen.body["base"], "main");
}

#[tokio::test]
async fn an_existing_pull_request_from_the_same_head_is_reused() {
    let list = "GET /api/v3/repos/bippsoft/angelia/pulls?head=bippsoft%3Aangelia%2Ftask-7&base=main&state=open";
    let (github, stand_in) = serve(
        StandIn::default()
            .on(
                "POST /api/v3/repos/bippsoft/angelia/pulls",
                422,
                json!({"message": "Validation Failed"}),
            )
            .on(list, 200, json!([pull(9, "open", Value::Null)]))
            .on(
                "GET /api/v3/repos/bippsoft/angelia/pulls/9",
                200,
                pull(9, "closed", json!("2026-12-23T10:00:00Z")),
            ),
    )
    .await;

    let reused = github
        .open_pull_request(&repo(), &new_pull_request())
        .await
        .unwrap();
    assert_eq!((reused.number, reused.state), (9, PullRequestState::Open));
    assert_eq!(stand_in.targets()[1], list);

    let merged = github.pull_request(&repo(), 9).await.unwrap();
    assert_eq!(merged.state, PullRequestState::Merged);
}

#[tokio::test]
async fn branch_rules_come_from_every_active_ruleset() {
    let rules = json!([
        {"type": "required_signatures", "ruleset_id": 1},
        {"type": "non_fast_forward", "ruleset_id": 1},
        {"type": "required_status_checks", "ruleset_id": 1, "parameters": {
            "strict_required_status_checks_policy": false,
            "required_status_checks": [
                {"context": "nix flake check", "integration_id": 15368},
                {"context": "docs"},
            ],
        }},
        {"type": "required_status_checks", "ruleset_id": 2, "parameters": {
            "strict_required_status_checks_policy": true,
            "required_status_checks": [{"context": "docs"}],
        }},
    ]);
    let target =
        "GET /api/v3/repos/bippsoft/angelia/rules/branches/release/1.x?per_page=100&page=1";
    let (github, _) = serve(StandIn::default().on(target, 200, rules)).await;

    let rules = github.branch_rules(&repo(), "release/1.x").await.unwrap();
    assert!(rules.requires_signatures);
    assert!(!rules.requires_pull_request);
    assert!(!rules.requires_linear_history);
    let names: Vec<_> = rules
        .required_checks
        .iter()
        .map(|c| (c.name.as_str(), c.app_id))
        .collect();
    assert_eq!(names, [("nix flake check", Some(15368)), ("docs", None)]);
}

fn required(name: &str, app_id: Option<u64>) -> RequiredCheck {
    RequiredCheck {
        name: name.to_owned(),
        app_id,
    }
}

#[tokio::test]
async fn required_checks_are_read_for_a_sha_across_runs_statuses_and_pages() {
    let run = |name: &str, status: &str, conclusion: Value, app: u64| json!({"name": name, "status": status, "conclusion": conclusion, "app": {"id": app}});
    // A full first page, so the client asks for the second.
    let mut first: Vec<Value> = (0..100)
        .map(|n| run(&format!("matrix {n}"), "completed", json!("success"), 1))
        .collect();
    first[0] = run("build", "completed", json!("success"), 15368);
    let second = vec![
        run("build", "completed", json!("failure"), 99),
        run("lint", "in_progress", Value::Null, 1),
        run("fmt", "completed", json!("skipped"), 1),
    ];
    let runs = format!(
        "GET /api/v3/repos/bippsoft/angelia/commits/{SHA}/check-runs?filter=latest&per_page=100"
    );
    let status =
        format!("GET /api/v3/repos/bippsoft/angelia/commits/{SHA}/status?per_page=100&page=1");
    let (github, stand_in) = serve(
        StandIn::default()
            .on(
                &format!("{runs}&page=1"),
                200,
                json!({"total_count": 103, "check_runs": first}),
            )
            .on(
                &format!("{runs}&page=2"),
                200,
                json!({"total_count": 103, "check_runs": second}),
            )
            .on(
                &status,
                200,
                json!({"state": "pending", "statuses": [
                    {"context": "docs", "state": "success"},
                    {"context": "build", "state": "error"},
                ]}),
            ),
    )
    .await;

    let wanted = [
        required("build", Some(15368)),
        required("lint", None),
        required("fmt", None),
        required("docs", None),
        required("deploy", None),
    ];
    let results = github.checks(&repo(), SHA, &wanted).await.unwrap();
    let states: Vec<_> = results
        .iter()
        .map(|r| (r.check.name.as_str(), r.state))
        .collect();
    // The failing run and status of `build` come from no app the rule names.
    assert_eq!(
        states,
        [
            ("build", CheckState::Passed),
            ("lint", CheckState::Pending),
            ("fmt", CheckState::Passed),
            ("docs", CheckState::Passed),
            ("deploy", CheckState::Missing),
        ]
    );
    assert_eq!(verdict(&results), Verdict::Waiting);
    assert_eq!(stand_in.targets().len(), 3);

    let failed = github
        .checks(&repo(), SHA, &[required("build", None)])
        .await
        .unwrap();
    assert_eq!(verdict(&failed), Verdict::Failed);
    assert!(github.checks(&repo(), "main", &wanted).await.is_err());
}

#[tokio::test]
async fn refusals_and_rate_limits_are_told_apart() {
    let base = "GET /api/v3/repos/bippsoft/angelia/pulls";
    let (github, _) = serve(
        StandIn::default()
            .on(
                &format!("{base}/1"),
                401,
                json!({"message": "Bad credentials"}),
            )
            .on_with(&format!("{base}/2"), 403, ("x-ratelimit-remaining", "0"))
            .on(&format!("{base}/3"), 502, json!({})),
    )
    .await;
    let error = github.pull_request(&repo(), 1).await.unwrap_err();
    assert!(
        matches!(&error, ForgeError::Refused { status: 401, message } if message == "Bad credentials")
    );
    assert!(!error.is_transient());
    let error = github.pull_request(&repo(), 2).await.unwrap_err();
    assert!(matches!(error, ForgeError::RateLimited(403)) && error.is_transient());
    assert!(
        github
            .pull_request(&repo(), 3)
            .await
            .unwrap_err()
            .is_transient()
    );
}

#[test]
fn the_token_travels_only_over_tls_or_loopback() {
    angelia_tls::install_crypto_provider();
    let token = || SecretString::from("ghp_stand_in");
    for good in [
        API_URL,
        "https://github.example/api/v3",
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
    ] {
        assert!(
            GitHub::new(Url::parse(good).unwrap(), token()).is_ok(),
            "{good}"
        );
    }
    for bad in [
        "http://github.example",
        "ftp://127.0.0.1",
        "https://github.example/?a=1",
    ] {
        assert!(
            GitHub::new(Url::parse(bad).unwrap(), token()).is_err(),
            "{bad}"
        );
    }
    for bad in ["angelia", "a/b/c", "/angelia", "../x"] {
        let repo = Repository {
            path: bad.to_owned(),
        };
        assert!(owner_and_name(&repo).is_err(), "{bad}");
    }
}
