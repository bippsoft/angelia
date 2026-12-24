//! [`Forge`] on the GitHub REST API, version `2022-11-28`, under ADR 0052.
//!
//! The daemon authenticates as the user with their own token on the host,
//! under ADR 0022, and reads it through [`TOKEN`] under ADR 0012. Required
//! checks come from the active rulesets on the target branch. A check passes
//! when its check run or its commit status says so.

use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use reqwest::{RequestBuilder, StatusCode};
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use url::{Host, Url};

use super::{
    BranchRules, CheckResult, CheckState, Forge, ForgeError, NewPullRequest, PullRequest,
    PullRequestState, Repository, RequiredCheck, check_sha,
};
use crate::secret::SecretSpec;

/// The API of github.com. GitHub Enterprise Server serves it under `/api/v3`.
pub const API_URL: &str = "https://api.github.com";

/// The user's GitHub token, from the systemd credential `githubToken` or
/// from `--github-token-file`.
pub const TOKEN: SecretSpec = SecretSpec {
    what: "GitHub token",
    credential: "githubToken",
    file_option: "--github-token-file",
};

const API_VERSION: &str = "2022-11-28";
const TIMEOUT: Duration = Duration::from_secs(30);
const PER_PAGE: usize = 100;
/// Pages read from one list, so a list of up to 1,000 entries is read whole.
const MAX_PAGES: usize = 10;

pub struct GitHub {
    http: reqwest::Client,
    api: Url,
    token: SecretString,
}

impl GitHub {
    /// A client for the API at `api` with `token`. The token travels only
    /// over `https`, or over `http` to a loopback address for tests.
    pub fn new(api: Url, token: SecretString) -> Result<Self, ForgeError> {
        let loopback = match api.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
            Some(Host::Domain(name)) => name == "localhost",
            None => false,
        };
        let secure = api.scheme() == "https" || (api.scheme() == "http" && loopback);
        if !secure || api.cannot_be_a_base() || api.query().is_some() {
            return Err(ForgeError::Config(
                "the GitHub API URL must be https, or http to a loopback address".to_owned(),
            ));
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("angelia-daemon/", env!("CARGO_PKG_VERSION")))
            .timeout(TIMEOUT)
            .build()
            .map_err(|error| ForgeError::Config(format!("cannot set up HTTP: {error}")))?;
        Ok(Self { http, api, token })
    }

    /// The URL of `segments` under `/repos/<owner>/<repo>`, each segment
    /// percent-encoded on its own.
    fn repo_url(&self, repo: &Repository, segments: &[&str]) -> Result<Url, ForgeError> {
        let (owner, name) = owner_and_name(repo)?;
        let mut url = self.api.clone();
        url.path_segments_mut()
            .map_err(|()| ForgeError::Config("the GitHub API URL cannot be a base".to_owned()))?
            .pop_if_empty()
            .extend(["repos", owner, name])
            .extend(segments);
        Ok(url)
    }

    /// Sends `request` with the token and reads a JSON answer.
    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ForgeError> {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", self.token.expose_secret()))
            .map_err(|_| {
            ForgeError::Config("the GitHub token is not a header value".to_owned())
        })?;
        bearer.set_sensitive(true);
        let response = request
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .header(AUTHORIZATION, bearer)
            .send()
            .await
            .map_err(|error| ForgeError::Unreachable(error.to_string()))?;
        let status = response.status();
        if status.is_success() {
            return response
                .json()
                .await
                .map_err(|error| ForgeError::Body(error.to_string()));
        }
        // GitHub answers an exhausted primary rate limit with 403 and a zero
        // remaining count, and a secondary limit with 403 or 429.
        let exhausted = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining == "0");
        let message = response
            .json::<Value>()
            .await
            .ok()
            .and_then(|body| body["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| status.to_string());
        let status_code = status.as_u16();
        Err(match status {
            StatusCode::TOO_MANY_REQUESTS => ForgeError::RateLimited(status_code),
            StatusCode::FORBIDDEN if exhausted => ForgeError::RateLimited(status_code),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ForgeError::Refused {
                status: status_code,
                message,
            },
            _ => ForgeError::Unexpected {
                status: status_code,
                message,
            },
        })
    }

    /// Reads every page of a list, taking the entries from each answer with `take`.
    async fn pages<P: DeserializeOwned, T>(
        &self,
        url: Url,
        take: impl Fn(P) -> Vec<T>,
    ) -> Result<Vec<T>, ForgeError> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut url = url.clone();
            url.query_pairs_mut()
                .append_pair("per_page", &PER_PAGE.to_string())
                .append_pair("page", &page.to_string());
            let entries = take(self.json(self.http.get(url)).await?);
            let last = entries.len() < PER_PAGE;
            all.extend(entries);
            if last {
                break;
            }
        }
        Ok(all)
    }
}

fn owner_and_name(repo: &Repository) -> Result<(&str, &str), ForgeError> {
    let error = || ForgeError::Repository(repo.path.clone());
    let (owner, name) = repo.path.split_once('/').ok_or_else(error)?;
    let part = |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains('/');
    if part(owner) && part(name) {
        Ok((owner, name))
    } else {
        Err(error())
    }
}

#[derive(Deserialize)]
struct Pull {
    number: u64,
    html_url: String,
    state: String,
    #[serde(default)]
    merged: bool,
    merged_at: Option<String>,
    head: Head,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
}

impl From<Pull> for PullRequest {
    fn from(pull: Pull) -> Self {
        // A listed pull request carries `merged_at` but not `merged`.
        let state = if pull.merged || pull.merged_at.is_some() {
            PullRequestState::Merged
        } else if pull.state == "open" {
            PullRequestState::Open
        } else {
            PullRequestState::Closed
        };
        Self {
            number: pull.number,
            url: pull.html_url,
            head_sha: pull.head.sha,
            state,
        }
    }
}

#[derive(Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    parameters: Option<RuleParameters>,
}

#[derive(Deserialize)]
struct RuleParameters {
    #[serde(default)]
    required_status_checks: Vec<StatusCheckRule>,
}

#[derive(Deserialize)]
struct StatusCheckRule {
    context: String,
    integration_id: Option<u64>,
}

#[derive(Deserialize)]
struct CheckRuns {
    check_runs: Vec<CheckRun>,
}

#[derive(Deserialize)]
struct CheckRun {
    name: String,
    status: String,
    conclusion: Option<String>,
    app: Option<App>,
}

#[derive(Deserialize)]
struct App {
    id: u64,
}

#[derive(Deserialize)]
struct CombinedStatus {
    statuses: Vec<Status>,
}

#[derive(Deserialize)]
struct Status {
    context: String,
    state: String,
}

/// GitHub counts a neutral or skipped run as passing a required check.
fn run_state(run: &CheckRun) -> CheckState {
    match (run.status.as_str(), run.conclusion.as_deref()) {
        ("completed", Some("success" | "neutral" | "skipped")) => CheckState::Passed,
        ("completed", Some(_)) => CheckState::Failed,
        _ => CheckState::Pending,
    }
}

fn status_state(status: &Status) -> CheckState {
    match status.state.as_str() {
        "success" => CheckState::Passed,
        "pending" => CheckState::Pending,
        _ => CheckState::Failed,
    }
}

#[async_trait]
impl Forge for GitHub {
    async fn open_pull_request(
        &self,
        repo: &Repository,
        request: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        let url = self.repo_url(repo, &["pulls"])?;
        let body = json!({
            "title": request.title,
            "head": request.head.as_str(),
            "base": request.base,
            "body": request.body,
        });
        match self
            .json::<Pull>(self.http.post(url.clone()).json(&body))
            .await
        {
            Ok(pull) => Ok(pull.into()),
            // GitHub refuses a second pull request from one head into one
            // base with 422, so the open one is looked up.
            Err(error @ ForgeError::Unexpected { status: 422, .. }) => {
                let (owner, _) = owner_and_name(repo)?;
                let mut url = url;
                url.query_pairs_mut()
                    .append_pair("head", &format!("{owner}:{}", request.head.as_str()))
                    .append_pair("base", &request.base)
                    .append_pair("state", "open");
                let open: Vec<Pull> = self.json(self.http.get(url)).await?;
                open.into_iter().next().map(Into::into).ok_or(error)
            }
            Err(error) => Err(error),
        }
    }

    async fn pull_request(
        &self,
        repo: &Repository,
        number: u64,
    ) -> Result<PullRequest, ForgeError> {
        let url = self.repo_url(repo, &["pulls", &number.to_string()])?;
        Ok(self.json::<Pull>(self.http.get(url)).await?.into())
    }

    async fn branch_rules(
        &self,
        repo: &Repository,
        branch: &str,
    ) -> Result<BranchRules, ForgeError> {
        let mut segments = vec!["rules", "branches"];
        segments.extend(branch.split('/'));
        let url = self.repo_url(repo, &segments)?;
        let rules = self.pages(url, |rules: Vec<Rule>| rules).await?;
        let mut out = BranchRules::default();
        for rule in rules {
            match rule.kind.as_str() {
                "pull_request" => out.requires_pull_request = true,
                "required_signatures" => out.requires_signatures = true,
                "required_linear_history" => out.requires_linear_history = true,
                "required_status_checks" => {
                    let checks = rule.parameters.map(|p| p.required_status_checks);
                    for check in checks.into_iter().flatten() {
                        let check = RequiredCheck {
                            name: check.context,
                            app_id: check.integration_id,
                        };
                        // Two rulesets can require the same check.
                        if !out.required_checks.contains(&check) {
                            out.required_checks.push(check);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }

    async fn checks(
        &self,
        repo: &Repository,
        sha: &str,
        required: &[RequiredCheck],
    ) -> Result<Vec<CheckResult>, ForgeError> {
        check_sha(sha)?;
        if required.is_empty() {
            return Ok(Vec::new());
        }
        let mut url = self.repo_url(repo, &["commits", sha, "check-runs"])?;
        url.query_pairs_mut().append_pair("filter", "latest");
        let runs = self.pages(url, |runs: CheckRuns| runs.check_runs).await?;
        let url = self.repo_url(repo, &["commits", sha, "status"])?;
        let statuses = self
            .pages(url, |combined: CombinedStatus| combined.statuses)
            .await?;
        Ok(required
            .iter()
            .map(|check| {
                let runs = runs
                    .iter()
                    .filter(|run| run.name == check.name)
                    .filter(|run| {
                        check
                            .app_id
                            .is_none_or(|id| run.app.as_ref().is_some_and(|app| app.id == id))
                    })
                    .map(run_state);
                // A commit status names no app, so it cannot meet a rule that names one.
                let statuses = statuses
                    .iter()
                    .filter(|status| check.app_id.is_none() && status.context == check.name)
                    .map(status_state);
                let state = runs.chain(statuses).max().unwrap_or(CheckState::Missing);
                CheckResult {
                    check: check.clone(),
                    state,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests;
