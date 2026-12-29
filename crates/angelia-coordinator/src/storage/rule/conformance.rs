//! Conformance cases for [`RuleStorage`] under ADR 0081.
//!
//! [`storage_tests!`](crate::storage::conformance::storage_tests) expands
//! [`rule_tests!`] into a nested `rule` module, so a backend that runs the
//! storage cases runs these too.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::approval::{RuleCall, RuleEffect, RuleId, RuleTarget};
use angelia_protocol::session::ItemId;
use serde_json::json;

use crate::storage::conformance::Fixture;
use crate::storage::daemon::conformance::enrolled;
use crate::storage::{
    AuditAction, AuditActor, AuditSubject, DaemonId, Identity, NewRule, NewTask, Rule, RuleScope,
    RuleStorage, Storage, StorageError, TaskId, UserId,
};

/// Expands to one test per case, each against a fresh fixture.
macro_rules! rule_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod rule {
            $crate::storage::rule::conformance::rule_tests!(
                @storage $fixture [$(#[$meta])*];
                a_task_rule_answers_in_its_task_and_audits_the_answer,
                a_repository_rule_answers_in_its_users_tasks_of_the_repository,
                a_rejection_wins_over_an_allowing_rule,
                rules_are_listed_oldest_first_and_revoked_with_their_events,
                a_rule_needs_a_task_of_its_tenant_and_a_valid_target,
            );
            $crate::storage::rule::conformance::rule_tests!(
                @fixture $fixture [$(#[$meta])*];
                rules_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::rule::conformance::rule_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::rule::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::rule::conformance::rule_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::rule::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use rule_tests;

const TENANT: &str = "default";

/// A fixed time in whole seconds, so every stored time reads back equal.
fn at(offset: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset)
}

async fn user(storage: &dyn Storage, name: &str) -> UserId {
    storage
        .create_user(&Identity::local(name), None)
        .await
        .unwrap()
        .id
}

async fn task(storage: &dyn Storage, by: UserId, daemon: DaemonId, repository: &str) -> TaskId {
    storage
        .create_task(&NewTask {
            tenant: TENANT,
            daemon,
            repository,
            agent: "claude",
            created_by: by,
            now: at(0),
        })
        .await
        .unwrap()
        .id
}

fn edit(path: &str) -> RuleCall {
    RuleCall {
        tool: "Edit".into(),
        input: json!({"file_path": path}),
        paths: vec![path.into()],
    }
}

fn file(path: &str) -> RuleTarget {
    RuleTarget::File {
        tool: "Edit".into(),
        path: path.into(),
    }
}

fn directory(path: &str) -> RuleTarget {
    RuleTarget::Directory {
        tool: "Edit".into(),
        path: path.into(),
    }
}

async fn create(
    storage: &dyn Storage,
    task: TaskId,
    user: UserId,
    scope: RuleScope,
    target: &RuleTarget,
    effect: RuleEffect,
    now: u64,
) -> Result<Rule, StorageError> {
    storage
        .create_rule(&NewRule {
            tenant: TENANT,
            task,
            user,
            scope,
            target,
            effect,
            now: at(now),
        })
        .await
}

/// The rule that answers `call` in `task`, by id.
async fn answer(storage: &dyn Storage, task: TaskId, call: &RuleCall) -> Option<RuleId> {
    storage
        .answer_with_rule(TENANT, task, &ItemId::from("it-1"), call)
        .await
        .unwrap()
        .map(|(rule, _)| rule.id)
}

pub async fn a_task_rule_answers_in_its_task_and_audits_the_answer(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    let first = task(storage, owner, daemon, "angelia").await;
    let second = task(storage, owner, daemon, "angelia").await;
    let rule = create(
        storage,
        first,
        owner,
        RuleScope::Task,
        &file("src/lib.rs"),
        RuleEffect::Allow,
        10,
    )
    .await
    .unwrap();
    assert_eq!(rule.task, first);
    assert_eq!(rule.daemon, daemon);
    assert_eq!(rule.repository, "angelia");
    assert_eq!(rule.user, owner);
    assert_eq!(rule.created_at, at(10));

    let (answered, event) = storage
        .answer_with_rule(TENANT, first, &ItemId::from("it-7"), &edit("src/lib.rs"))
        .await
        .unwrap()
        .expect("the rule answers in its task");
    assert_eq!(answered, rule);
    assert_eq!(event.action, AuditAction::ApprovalAllowed);
    assert_eq!(
        event.actor,
        AuditActor::Rule {
            rule: rule.id.clone(),
            owner,
        }
    );
    let subject = AuditSubject::Approval {
        thread: first.to_string().as_str().into(),
        item: "it-7".into(),
    };
    assert_eq!(event.subject, subject);
    assert_eq!(
        storage.audit_events_for_subject(&subject).await.unwrap(),
        vec![event]
    );

    assert_eq!(answer(storage, second, &edit("src/lib.rs")).await, None);
    assert_eq!(answer(storage, first, &edit("src/main.rs")).await, None);
    assert_eq!(
        answer(storage, TaskId::generate(), &edit("src/lib.rs")).await,
        None
    );
}

pub async fn a_repository_rule_answers_in_its_users_tasks_of_the_repository(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let other = user(storage, "other").await;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    let second_daemon = enrolled(storage, owner, "laptop").await.id;
    let made_in = task(storage, owner, daemon, "angelia").await;
    let later = task(storage, owner, daemon, "angelia").await;
    let elsewhere = task(storage, owner, daemon, "website").await;
    let theirs = task(storage, other, daemon, "angelia").await;
    let other_host = task(storage, owner, second_daemon, "angelia").await;
    let rule = create(
        storage,
        made_in,
        owner,
        RuleScope::Repository,
        &directory("src"),
        RuleEffect::Allow,
        10,
    )
    .await
    .unwrap();

    let call = edit("src/lib.rs");
    assert_eq!(answer(storage, made_in, &call).await, Some(rule.id.clone()));
    assert_eq!(answer(storage, later, &call).await, Some(rule.id.clone()));
    for task in [elsewhere, theirs, other_host] {
        assert_eq!(answer(storage, task, &call).await, None, "{task}");
    }
}

pub async fn a_rejection_wins_over_an_allowing_rule(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    let made_in = task(storage, owner, daemon, "angelia").await;
    let allowed = create(
        storage,
        made_in,
        owner,
        RuleScope::Repository,
        &directory("."),
        RuleEffect::Allow,
        10,
    )
    .await
    .unwrap();
    let rejected = create(
        storage,
        made_in,
        owner,
        RuleScope::Task,
        &file("Cargo.lock"),
        RuleEffect::Reject,
        20,
    )
    .await
    .unwrap();
    assert_eq!(
        answer(storage, made_in, &edit("Cargo.lock")).await,
        Some(rejected.id.clone())
    );
    assert_eq!(
        answer(storage, made_in, &edit("src/lib.rs")).await,
        Some(allowed.id)
    );
    let (_, event) = storage
        .answer_with_rule(TENANT, made_in, &ItemId::from("it-3"), &edit("Cargo.lock"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.action, AuditAction::ApprovalRejected);
}

pub async fn rules_are_listed_oldest_first_and_revoked_with_their_events(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let revoker = user(storage, "revoker").await;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    let made_in = task(storage, owner, daemon, "angelia").await;
    let command = RuleTarget::Call {
        tool: "Bash".into(),
        input: json!({"command": "cargo test"}),
    };
    let second = create(
        storage,
        made_in,
        owner,
        RuleScope::Task,
        &command,
        RuleEffect::Allow,
        20,
    )
    .await
    .unwrap();
    let first = create(
        storage,
        made_in,
        owner,
        RuleScope::Repository,
        &file("README.md"),
        RuleEffect::Reject,
        10,
    )
    .await
    .unwrap();
    assert_eq!(
        storage.rules(TENANT).await.unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(storage.rules("acme").await.unwrap(), Vec::new());

    assert_eq!(
        storage
            .revoke_rule("acme", &second.id, revoker)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        storage
            .revoke_rule(TENANT, &second.id, revoker)
            .await
            .unwrap(),
        Some(second.clone())
    );
    assert_eq!(
        storage
            .revoke_rule(TENANT, &second.id, revoker)
            .await
            .unwrap(),
        None
    );
    assert_eq!(storage.rules(TENANT).await.unwrap(), vec![first]);
    let call = RuleCall {
        tool: "Bash".into(),
        input: json!({"command": "cargo test"}),
        paths: Vec::new(),
    };
    assert_eq!(answer(storage, made_in, &call).await, None);

    let events: Vec<_> = storage
        .audit_events_for_subject(&AuditSubject::Rule(second.id.clone()))
        .await
        .unwrap()
        .into_iter()
        .map(|event| (event.actor, event.action))
        .collect();
    assert_eq!(
        events,
        [
            (AuditActor::User(owner), AuditAction::RuleCreated),
            (AuditActor::User(revoker), AuditAction::RuleRevoked),
        ]
    );
}

pub async fn a_rule_needs_a_task_of_its_tenant_and_a_valid_target(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    let made_in = task(storage, owner, daemon, "angelia").await;
    let unknown = create(
        storage,
        TaskId::generate(),
        owner,
        RuleScope::Task,
        &file("a"),
        RuleEffect::Allow,
        0,
    )
    .await;
    assert!(
        matches!(unknown, Err(StorageError::UnknownTask)),
        "{unknown:?}"
    );
    let other_tenant = storage
        .create_rule(&NewRule {
            tenant: "acme",
            task: made_in,
            user: owner,
            scope: RuleScope::Task,
            target: &file("a"),
            effect: RuleEffect::Allow,
            now: at(0),
        })
        .await;
    assert!(
        matches!(other_tenant, Err(StorageError::UnknownTask)),
        "{other_tenant:?}"
    );
    for target in [file("../a"), directory("/etc"), file("")] {
        let refused = create(
            storage,
            made_in,
            owner,
            RuleScope::Task,
            &target,
            RuleEffect::Allow,
            0,
        )
        .await;
        assert!(
            matches!(refused, Err(StorageError::InvalidRule)),
            "{refused:?}"
        );
    }
    assert_eq!(storage.rules(TENANT).await.unwrap(), Vec::new());
}

pub async fn rules_survive_reopen(fixture: &impl Fixture) {
    let storage = fixture.open().await;
    let owner = user(&storage, "owner").await;
    let daemon = enrolled(&storage, owner, "devbox").await.id;
    let made_in = task(&storage, owner, daemon, "angelia").await;
    let rule = create(
        &storage,
        made_in,
        owner,
        RuleScope::Task,
        &directory("src"),
        RuleEffect::Allow,
        10,
    )
    .await
    .unwrap();
    storage.close().await;

    let storage = fixture.open().await;
    assert_eq!(storage.rules(TENANT).await.unwrap(), vec![rule]);
    storage.close().await;
}
