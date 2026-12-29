//! Audit log tests written against [`AuditLog`], so every backend runs the same cases.
//!
//! [`storage_tests!`](crate::storage::conformance::storage_tests) expands
//! [`audit_tests!`] into a nested `audit` module, so a backend that runs the
//! storage cases runs these too. The backend type must also implement
//! [`RawStatement`], which lets a case check that the database itself
//! rejects changes to audit rows.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::approval::RuleId;
use angelia_protocol::session::ItemId;
use angelia_protocol::{TenantId, ThreadId};

use super::{AuditAction, AuditActor, AuditEvent, AuditLanding, AuditLog as _, AuditSubject};
use crate::storage::conformance::Fixture;
use crate::storage::daemon::conformance::{enrolled, mint};
use crate::storage::{DaemonId, Identity, Storage, StorageError, UserId};

/// Runs one SQL statement against the backend's database without the storage API.
pub(crate) trait RawStatement {
    /// Returns the number of rows the statement affected.
    async fn execute_raw(&self, sql: &str) -> Result<u64, sqlx::Error>;
}

/// Removes `action` from the lookup table that `audit_events.action`
/// references, so appending an event with it fails on every backend.
pub(crate) async fn refuse_action(storage: &impl RawStatement, action: AuditAction) {
    let sql = format!(
        "DELETE FROM audit_actions WHERE name = '{}'",
        action.as_str()
    );
    assert_eq!(storage.execute_raw(&sql).await.unwrap(), 1);
}

/// Expands to a module with one test per audit case, each against a fresh fixture.
///
/// `$fixture` names the same async function the caller of `storage_tests!`
/// passed, which is one module further out than this expansion.
macro_rules! audit_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod audit {
            $crate::storage::audit::conformance::audit_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_audit_events,
                appended_event_reads_back_by_time_subject_and_actor,
                every_action_and_subject_kind_is_stored,
                events_are_read_in_append_order,
                time_range_includes_its_start_and_excludes_its_end,
                subject_query_matches_kind_id_and_thread,
                actor_query_matches_kind_user_and_rule,
                unknown_user_actor_is_rejected,
                empty_ids_are_rejected,
                daemon_events_name_their_daemon,
                daemon_actor_and_subject_name_one_known_daemon,
                client_addresses_are_stored_and_a_client_actor_needs_one,
                database_rejects_update_and_delete_of_audit_rows,
                landing_columns_are_whole_and_only_on_a_landed_event,
            );
            $crate::storage::audit::conformance::audit_tests!(
                @fixture $fixture [$(#[$meta])*];
                audit_events_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::audit::conformance::audit_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::audit::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::audit::conformance::audit_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::audit::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use audit_tests;

/// A range that holds every time a test can record.
fn all_time() -> std::ops::Range<SystemTime> {
    UNIX_EPOCH..SystemTime::now() + Duration::from_secs(3600)
}

fn task(id: &str) -> AuditSubject {
    AuditSubject::Task(id.to_owned())
}

fn approval(thread: &str, item: &str) -> AuditSubject {
    AuditSubject::Approval {
        thread: ThreadId::from(thread),
        item: ItemId::from(item),
    }
}

async fn user(storage: &dyn Storage, subject: &str) -> UserId {
    storage
        .create_user(&Identity::local(subject), None)
        .await
        .unwrap()
        .id
}

async fn all_events(storage: &dyn Storage) -> Vec<AuditEvent> {
    storage.audit_events_between(all_time()).await.unwrap()
}

/// Waits until the clock has moved past `time` by more than a microsecond,
/// so the next event gets a later timestamp.
fn wait_past(time: SystemTime) {
    while SystemTime::now() < time + Duration::from_micros(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub async fn fresh_storage_has_no_audit_events(storage: &dyn Storage) {
    assert_eq!(all_events(storage).await, Vec::new());
    assert_eq!(
        storage.audit_events_for_subject(&task("t")).await.unwrap(),
        Vec::new()
    );
    assert_eq!(
        storage
            .audit_events_by_actor(&AuditActor::Coordinator)
            .await
            .unwrap(),
        Vec::new()
    );
}

pub async fn appended_event_reads_back_by_time_subject_and_actor(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let actor = AuditActor::User(owner);
    let subject = approval("thread-1", "item-1");

    let before = SystemTime::now() - Duration::from_secs(1);
    let event = storage
        .append_audit_event(&actor, AuditAction::ApprovalAllowed, &subject)
        .await
        .unwrap();
    let after = SystemTime::now() + Duration::from_secs(1);

    assert_eq!(event.actor, actor);
    assert_eq!(event.action, AuditAction::ApprovalAllowed);
    assert_eq!(event.subject, subject);
    assert!(before <= event.recorded_at && event.recorded_at <= after);
    let micros = event.recorded_at.duration_since(UNIX_EPOCH).unwrap();
    assert_eq!(micros.subsec_nanos() % 1_000, 0, "whole microseconds");

    let expected = vec![event];
    assert_eq!(
        storage.audit_events_between(before..after).await.unwrap(),
        expected
    );
    assert_eq!(
        storage.audit_events_for_subject(&subject).await.unwrap(),
        expected
    );
    assert_eq!(
        storage.audit_events_by_actor(&actor).await.unwrap(),
        expected
    );
}

pub async fn every_action_and_subject_kind_is_stored(storage: &dyn Storage) {
    // Each name must be in the backend's lookup tables, so a new variant
    // without its migration fails here.
    let owner = user(storage, "owner").await;
    let daemon = enrolled(storage, owner, "daemon-token").await.id;
    let join = mint(storage, owner, "join", 3600).await.id;
    let setup = all_events(storage).await.len();
    let actors = [
        AuditActor::User(owner),
        AuditActor::Rule {
            rule: RuleId::from("rule-1"),
            owner,
        },
        AuditActor::Coordinator,
        AuditActor::Daemon(daemon),
        AuditActor::Client,
    ];
    let subjects = [
        approval("thread-1", "item-1"),
        AuditSubject::SigningRequest("signing-1".to_owned()),
        task("task-1"),
        AuditSubject::Daemon(daemon),
        AuditSubject::JoinToken(join),
        AuditSubject::Tenant(TenantId::from("default")),
        AuditSubject::Passkey(vec![0xfb, 0xff, 0x00]),
        AuditSubject::Rule(RuleId::from("rule-1")),
    ];

    let client = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    let mut appended = Vec::new();
    for action in AuditAction::ALL {
        for actor in &actors {
            for subject in &subjects {
                let event = storage.append_client_audit_event(actor, action, subject, client);
                appended.push(event.await.unwrap());
            }
        }
    }
    assert_eq!(all_events(storage).await[setup..], appended);
}

pub async fn events_are_read_in_append_order(storage: &dyn Storage) {
    let subject = task("task-1");
    let mut appended = Vec::new();
    for action in [
        AuditAction::SigningRequested,
        AuditAction::SigningDeclined,
        AuditAction::SigningRequested,
        AuditAction::SigningCompleted,
        AuditAction::Landed,
    ] {
        appended.push(
            storage
                .append_audit_event(&AuditActor::Coordinator, action, &subject)
                .await
                .unwrap(),
        );
    }

    for pair in appended.windows(2) {
        assert!(pair[0].id < pair[1].id, "{pair:?}");
    }
    assert_eq!(all_events(storage).await, appended);
    assert_eq!(
        storage.audit_events_for_subject(&subject).await.unwrap(),
        appended
    );
}

pub async fn time_range_includes_its_start_and_excludes_its_end(storage: &dyn Storage) {
    let mut events = Vec::new();
    for id in ["a", "b", "c"] {
        if let Some(previous) = events.last().map(|event: &AuditEvent| event.recorded_at) {
            wait_past(previous);
        }
        events.push(
            storage
                .append_audit_event(&AuditActor::Coordinator, AuditAction::Landed, &task(id))
                .await
                .unwrap(),
        );
    }
    let (a, b, c) = (events[0].clone(), events[1].clone(), events[2].clone());
    assert!(a.recorded_at < b.recorded_at && b.recorded_at < c.recorded_at);

    let between = |start: SystemTime, end: SystemTime| storage.audit_events_between(start..end);
    assert_eq!(
        between(a.recorded_at, c.recorded_at).await.unwrap(),
        vec![a.clone(), b.clone()]
    );
    assert_eq!(
        between(b.recorded_at, c.recorded_at).await.unwrap(),
        vec![b.clone()]
    );
    assert_eq!(
        between(b.recorded_at, b.recorded_at).await.unwrap(),
        Vec::new()
    );
    // A bound inside a microsecond rounds up, so it excludes an event at the
    // start of that microsecond.
    assert_eq!(
        between(b.recorded_at + Duration::from_nanos(1), all_time().end)
            .await
            .unwrap(),
        vec![c.clone()]
    );
    assert_eq!(
        between(UNIX_EPOCH, b.recorded_at + Duration::from_nanos(1))
            .await
            .unwrap(),
        vec![a, b]
    );
}

pub async fn subject_query_matches_kind_id_and_thread(storage: &dyn Storage) {
    // One id under different kinds or threads names different subjects.
    let subjects = [
        task("1"),
        AuditSubject::SigningRequest("1".to_owned()),
        approval("thread-1", "1"),
        approval("thread-2", "1"),
        approval("1", "thread-1"),
    ];
    let mut appended = Vec::new();
    for subject in &subjects {
        appended.push(
            storage
                .append_audit_event(&AuditActor::Coordinator, AuditAction::Landed, subject)
                .await
                .unwrap(),
        );
    }

    for (subject, event) in subjects.iter().zip(&appended) {
        assert_eq!(
            storage.audit_events_for_subject(subject).await.unwrap(),
            vec![event.clone()],
            "{subject:?}"
        );
    }
    assert_eq!(
        storage.audit_events_for_subject(&task("2")).await.unwrap(),
        Vec::new()
    );
}

pub async fn actor_query_matches_kind_user_and_rule(storage: &dyn Storage) {
    let alice = user(storage, "alice").await;
    let bob = user(storage, "bob").await;
    let actors = [
        AuditActor::User(alice),
        AuditActor::User(bob),
        AuditActor::Rule {
            rule: RuleId::from("rule-1"),
            owner: alice,
        },
        AuditActor::Rule {
            rule: RuleId::from("rule-2"),
            owner: alice,
        },
        AuditActor::Rule {
            rule: RuleId::from("rule-1"),
            owner: bob,
        },
        AuditActor::Coordinator,
    ];
    let mut appended = Vec::new();
    for actor in &actors {
        appended.push(
            storage
                .append_audit_event(actor, AuditAction::ApprovalRejected, &task("task-1"))
                .await
                .unwrap(),
        );
    }

    for (actor, event) in actors.iter().zip(&appended) {
        assert_eq!(
            storage.audit_events_by_actor(actor).await.unwrap(),
            vec![event.clone()],
            "{actor:?}"
        );
    }
}

pub async fn unknown_user_actor_is_rejected(storage: &dyn Storage) {
    let stranger = UserId::generate();
    for actor in [
        AuditActor::User(stranger),
        AuditActor::Rule {
            rule: RuleId::from("rule-1"),
            owner: stranger,
        },
    ] {
        let error = storage
            .append_audit_event(&actor, AuditAction::ApprovalAllowed, &task("task-1"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, StorageError::Query(query)
                if query.as_database_error().is_some_and(|db| db.is_foreign_key_violation())),
            "{actor:?}: {error}"
        );
    }
    assert_eq!(all_events(storage).await, Vec::new());
}

pub async fn empty_ids_are_rejected(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let cases = [
        (AuditActor::Coordinator, task("")),
        (
            AuditActor::Coordinator,
            AuditSubject::SigningRequest(String::new()),
        ),
        (AuditActor::Coordinator, approval("", "item-1")),
        (AuditActor::Coordinator, approval("thread-1", "")),
        (
            AuditActor::Rule {
                rule: RuleId::from(""),
                owner,
            },
            task("task-1"),
        ),
    ];
    for (actor, subject) in cases {
        let error = storage
            .append_audit_event(&actor, AuditAction::ApprovalAllowed, &subject)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, StorageError::Query(query)
                if query.as_database_error().is_some_and(|db| db.is_check_violation())),
            "{actor:?} {subject:?}: {error}"
        );
    }
    assert_eq!(all_events(storage).await, Vec::new());
}

pub async fn daemon_events_name_their_daemon(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let first = enrolled(storage, owner, "first").await.id;
    let second = enrolled(storage, owner, "second").await.id;
    let enrollments = storage.audit_events_for_daemon(first).await.unwrap();

    let by_daemon = storage
        .append_audit_event(&AuditActor::Daemon(first), AuditAction::Landed, &task("t"))
        .await
        .unwrap();
    let on_daemon = storage
        .append_audit_event(
            &AuditActor::User(owner),
            AuditAction::DaemonRevoked,
            &AuditSubject::Daemon(first),
        )
        .await
        .unwrap();
    let elsewhere = storage
        .append_audit_event(&AuditActor::User(owner), AuditAction::Landed, &task("t"))
        .await
        .unwrap();
    assert_eq!(by_daemon.daemon, Some(first));
    assert_eq!(on_daemon.daemon, Some(first));
    assert_eq!(elsewhere.daemon, None);

    let mut expected = enrollments;
    expected.extend([by_daemon.clone(), on_daemon.clone()]);
    assert_eq!(
        storage.audit_events_for_daemon(first).await.unwrap(),
        expected
    );
    assert_eq!(
        storage.audit_events_for_daemon(second).await.unwrap().len(),
        1,
        "only its enrollment"
    );
    // A daemon actor matches only its own daemon, and a user acting on a
    // daemon is still that user.
    let first_acted = storage
        .audit_events_by_actor(&AuditActor::Daemon(first))
        .await
        .unwrap();
    assert_eq!(first_acted.last(), Some(&by_daemon));
    assert!(
        storage
            .audit_events_by_actor(&AuditActor::Daemon(second))
            .await
            .unwrap()
            .iter()
            .all(|event| event.daemon == Some(second))
    );
    assert_eq!(
        storage
            .audit_events_by_actor(&AuditActor::User(owner))
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.action != AuditAction::JoinTokenCreated)
            .collect::<Vec<_>>(),
        vec![on_daemon, elsewhere]
    );
}

pub async fn daemon_actor_and_subject_name_one_known_daemon(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let first = enrolled(storage, owner, "first").await.id;
    let second = enrolled(storage, owner, "second").await.id;
    let before = all_events(storage).await;

    let error = storage
        .append_audit_event(
            &AuditActor::Daemon(first),
            AuditAction::DaemonTokenRotated,
            &AuditSubject::Daemon(second),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StorageError::Query(query)
            if query.as_database_error().is_some_and(|db| db.is_check_violation())),
        "{error}"
    );

    let stranger = DaemonId::generate();
    for (actor, subject) in [
        (AuditActor::Daemon(stranger), task("t")),
        (AuditActor::Coordinator, AuditSubject::Daemon(stranger)),
    ] {
        let error = storage
            .append_audit_event(&actor, AuditAction::DaemonEnrolled, &subject)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, StorageError::Query(query)
                if query.as_database_error().is_some_and(|db| db.is_foreign_key_violation())),
            "{actor:?} {subject:?}: {error}"
        );
    }
    assert_eq!(all_events(storage).await, before);
}

pub async fn client_addresses_are_stored_and_a_client_actor_needs_one(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let tenant = AuditSubject::Tenant(TenantId::from("default"));
    let error = storage
        .append_audit_event(
            &AuditActor::Client,
            AuditAction::PasswordLoginFailed,
            &tenant,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StorageError::Query(query)
            if query.as_database_error().is_some_and(|db| db.is_check_violation())),
        "{error}"
    );

    // A mapped IPv4 address is stored as the IPv4 address it maps.
    let mapped: IpAddr = "::ffff:198.51.100.7".parse().unwrap();
    let v6: IpAddr = "2001:db8::1".parse().unwrap();
    let failed = storage
        .append_client_audit_event(
            &AuditActor::Client,
            AuditAction::PasskeyLoginFailed,
            &tenant,
            mapped,
        )
        .await
        .unwrap();
    let passkey = AuditSubject::Passkey(vec![0x01; 1023]);
    let registered = storage
        .append_client_audit_event(
            &AuditActor::User(owner),
            AuditAction::PasskeyRegistered,
            &passkey,
            v6,
        )
        .await
        .unwrap();
    let landed = storage
        .append_audit_event(&AuditActor::User(owner), AuditAction::Landed, &task("t"))
        .await
        .unwrap();
    assert_eq!(
        failed.client,
        Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)))
    );
    assert_eq!(registered.client, Some(v6));
    assert_eq!(landed.client, None);

    assert_eq!(
        all_events(storage).await,
        vec![failed.clone(), registered.clone(), landed]
    );
    assert_eq!(
        storage
            .audit_events_by_actor(&AuditActor::Client)
            .await
            .unwrap(),
        vec![failed.clone()]
    );
    assert_eq!(
        storage.audit_events_for_subject(&tenant).await.unwrap(),
        vec![failed]
    );
    assert_eq!(
        storage.audit_events_for_subject(&passkey).await.unwrap(),
        vec![registered]
    );
}

pub async fn database_rejects_update_and_delete_of_audit_rows(
    storage: &(impl Storage + RawStatement),
) {
    let owner = user(storage, "owner").await;
    let event = storage
        .append_audit_event(
            &AuditActor::User(owner),
            AuditAction::SigningRequested,
            &AuditSubject::SigningRequest("signing-1".to_owned()),
        )
        .await
        .unwrap();

    for sql in [
        "UPDATE audit_events SET subject_id = 'rewritten'",
        "UPDATE audit_events SET action = action",
        "DELETE FROM audit_events",
    ] {
        let error = storage.execute_raw(sql).await.unwrap_err();
        assert!(error.as_database_error().is_some(), "{sql}: {error}");
    }
    assert_eq!(all_events(storage).await, vec![event]);
}

pub async fn landing_columns_are_whole_and_only_on_a_landed_event(
    storage: &(impl Storage + RawStatement),
) {
    let insert = |action: &str, landing: &str| {
        format!(
            "INSERT INTO audit_events (recorded_at, actor_kind, action, subject_kind, subject_id, \
             landing_repository, landing_target, landing_commit, landing_signer) \
             VALUES (0, 'coordinator', '{action}', 'task', 'task-1', {landing})"
        )
    };
    let whole = "'re-1', 'refs/heads/main', 'abc', 'F00D'";
    for sql in [
        insert("signing_completed", whole),
        insert("landed", "'re-1', 'refs/heads/main', 'abc', NULL"),
        insert("landed", "NULL, NULL, 'abc', NULL"),
        insert("landed", "'re-1', 'refs/heads/main', '', 'F00D'"),
        insert("landed", "'re-1', '', 'abc', 'F00D'"),
    ] {
        let error = storage.execute_raw(&sql).await.unwrap_err();
        assert!(error.as_database_error().is_some(), "{sql}: {error}");
    }
    assert_eq!(all_events(storage).await, Vec::new());

    assert_eq!(
        storage.execute_raw(&insert("landed", whole)).await.unwrap(),
        1
    );
    let events = all_events(storage).await;
    assert_eq!(
        events
            .iter()
            .map(|event| event.landing.clone())
            .collect::<Vec<_>>(),
        vec![Some(AuditLanding {
            repository: "re-1".to_owned(),
            target: "refs/heads/main".to_owned(),
            commit: "abc".to_owned(),
            signer: "F00D".to_owned(),
        })]
    );
    // An event appended through the trait carries no landing.
    let event = storage
        .append_audit_event(
            &AuditActor::Coordinator,
            AuditAction::Landed,
            &task("task-2"),
        )
        .await
        .unwrap();
    assert_eq!(event.landing, None);
    assert_eq!(all_events(storage).await.last(), Some(&event));
}

pub async fn audit_events_survive_reopen(fixture: &impl Fixture) {
    let first = fixture.open().await;
    let owner = user(&first, "owner").await;
    let event = first
        .append_audit_event(
            &AuditActor::User(owner),
            AuditAction::Landed,
            &task("task-1"),
        )
        .await
        .unwrap();
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(all_events(&second).await, vec![event.clone()]);
    let next = second
        .append_audit_event(
            &AuditActor::Coordinator,
            AuditAction::Landed,
            &task("task-2"),
        )
        .await
        .unwrap();
    assert!(next.id > event.id);
    second.close().await;
}
