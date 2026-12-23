//! Conformance cases for [`DaemonStorage`] under ADR 0045.
//!
//! [`storage_tests!`](crate::storage::conformance::storage_tests) expands
//! [`daemon_tests!`] into a nested `daemon` module, so a backend that runs
//! the storage cases runs these too.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::storage::conformance::Fixture;
use crate::storage::{
    AuditAction, AuditActor, AuditEvent, AuditSubject, Daemon, DaemonId, DaemonStorage as _,
    EnrollOutcome, Identity, JoinToken, JoinTokenId, NewDaemon, RevokeOutcome, Storage,
    StorageError, TokenHash, UserId,
};

/// Expands to one test per case, each against a fresh fixture.
macro_rules! daemon_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod daemon {
            $crate::storage::daemon::conformance::daemon_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_daemons,
                join_token_enrolls_one_daemon_once,
                expired_join_token_is_refused_and_deleted,
                unknown_join_token_is_refused,
                minting_deletes_expired_join_tokens,
                concurrent_enrollment_with_one_token_enrolls_once,
                pending_token_replaces_the_current_one_on_first_use,
                a_new_pending_token_replaces_an_earlier_one,
                concurrent_use_of_a_pending_token_rotates_once,
                revoked_daemon_loses_its_tokens,
                revocation_is_never_before_enrollment,
                join_token_for_an_unknown_user_is_rejected,
                daemon_name_is_optional_and_never_empty,
            );
            $crate::storage::daemon::conformance::daemon_tests!(
                @fixture $fixture [$(#[$meta])*];
                daemons_and_tokens_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::daemon::conformance::daemon_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::daemon::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::daemon::conformance::daemon_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::daemon::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use daemon_tests;

const TENANT: &str = "default";

/// A fixed start time in whole seconds, so every derived time is whole microseconds.
fn at(offset: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset)
}

async fn owner(storage: &dyn Storage) -> UserId {
    storage
        .create_user(&Identity::local("owner"), None)
        .await
        .unwrap()
        .id
}

/// A join token minted by `by` at `at(0)`, valid until `at(expires_in)`.
pub(crate) async fn mint(
    storage: &dyn Storage,
    by: UserId,
    name: &str,
    expires_in: u64,
) -> JoinToken {
    let token = JoinToken {
        id: JoinTokenId::generate(),
        hash: TokenHash::of(name),
        created_by: by,
        created_at: at(0),
        expires_at: at(expires_in),
    };
    storage.create_join_token(&token).await.unwrap();
    token
}

async fn enroll(
    storage: &dyn Storage,
    join: &str,
    now: SystemTime,
    token: &str,
) -> Result<EnrollOutcome, StorageError> {
    storage
        .enroll_daemon(
            &TokenHash::of(join),
            now,
            NewDaemon {
                tenant: TENANT,
                name: Some("devbox"),
                token: &TokenHash::of(token),
            },
        )
        .await
}

/// A daemon enrolled with the token `token`, by a join token `by` minted.
pub(crate) async fn enrolled(storage: &dyn Storage, by: UserId, token: &str) -> Daemon {
    let join = format!("join for {token}");
    mint(storage, by, &join, 3600).await;
    match enroll(storage, &join, at(60), token).await.unwrap() {
        EnrollOutcome::Enrolled(daemon) => daemon,
        other => panic!("expected an enrollment, got {other:?}"),
    }
}

async fn authenticate(storage: &dyn Storage, token: &str) -> Option<DaemonId> {
    storage
        .authenticate_daemon(&TokenHash::of(token))
        .await
        .unwrap()
        .map(|daemon| daemon.id)
}

/// The actions of `daemon`'s events, in order.
async fn actions(storage: &dyn Storage, daemon: DaemonId) -> Vec<AuditAction> {
    storage
        .audit_events_for_daemon(daemon)
        .await
        .unwrap()
        .into_iter()
        .map(|event| event.action)
        .collect()
}

pub async fn fresh_storage_has_no_daemons(storage: &dyn Storage) {
    assert_eq!(storage.daemons().await.unwrap(), Vec::new());
    assert_eq!(storage.daemon(DaemonId::generate()).await.unwrap(), None);
    assert_eq!(authenticate(storage, "token").await, None);
}

pub async fn join_token_enrolls_one_daemon_once(storage: &dyn Storage) {
    let by = owner(storage).await;
    let join = mint(storage, by, "join", 3600).await;

    let EnrollOutcome::Enrolled(daemon) = enroll(storage, "join", at(60), "first").await.unwrap()
    else {
        panic!("expected an enrollment");
    };
    assert_eq!(daemon.tenant, TENANT);
    assert_eq!(daemon.name.as_deref(), Some("devbox"));
    assert_eq!(daemon.enrolled_by, by);
    assert_eq!(daemon.enrolled_at, at(60));
    assert_eq!(daemon.revoked_at, None);
    assert_eq!(daemon.id.as_uuid().get_version_num(), 7);
    assert_eq!(
        storage.daemon(daemon.id).await.unwrap(),
        Some(daemon.clone())
    );
    assert_eq!(storage.daemons().await.unwrap(), vec![daemon.clone()]);
    assert_eq!(authenticate(storage, "first").await, Some(daemon.id));

    // A second use finds no token, before or after its expiry.
    assert_eq!(
        enroll(storage, "join", at(61), "second").await.unwrap(),
        EnrollOutcome::Unknown
    );
    assert_eq!(storage.daemons().await.unwrap(), vec![daemon.clone()]);
    assert_eq!(authenticate(storage, "second").await, None);

    let minted = storage
        .audit_events_for_subject(&AuditSubject::JoinToken(join.id))
        .await
        .unwrap();
    let described: Vec<_> = minted
        .iter()
        .map(|event| (event.actor.clone(), event.action, event.daemon))
        .collect();
    assert_eq!(
        described,
        vec![
            (AuditActor::User(by), AuditAction::JoinTokenCreated, None),
            (
                AuditActor::Daemon(daemon.id),
                AuditAction::DaemonEnrolled,
                Some(daemon.id)
            ),
        ]
    );
}

pub async fn expired_join_token_is_refused_and_deleted(storage: &dyn Storage) {
    let by = owner(storage).await;
    mint(storage, by, "join", 3600).await;

    // A token is expired from the second its expiry names.
    assert_eq!(
        enroll(storage, "join", at(3600), "token").await.unwrap(),
        EnrollOutcome::Expired
    );
    assert_eq!(
        enroll(storage, "join", at(0), "token").await.unwrap(),
        EnrollOutcome::Unknown
    );
    assert_eq!(storage.daemons().await.unwrap(), Vec::new());
}

pub async fn unknown_join_token_is_refused(storage: &dyn Storage) {
    let by = owner(storage).await;
    mint(storage, by, "join", 3600).await;
    assert_eq!(
        enroll(storage, "other", at(60), "token").await.unwrap(),
        EnrollOutcome::Unknown
    );
    // The real token is still pending.
    assert!(matches!(
        enroll(storage, "join", at(60), "token").await.unwrap(),
        EnrollOutcome::Enrolled(_)
    ));
}

pub async fn minting_deletes_expired_join_tokens(storage: &dyn Storage) {
    let by = owner(storage).await;
    mint(storage, by, "old", 10).await;
    // `old` expires at `at(10)`, the time the next token is minted at, so
    // minting deletes it and a later use finds no token at all.
    let new = JoinToken {
        id: JoinTokenId::generate(),
        hash: TokenHash::of("new"),
        created_by: by,
        created_at: at(10),
        expires_at: at(3600),
    };
    storage.create_join_token(&new).await.unwrap();
    assert_eq!(
        enroll(storage, "old", at(20), "token").await.unwrap(),
        EnrollOutcome::Unknown
    );
}

pub async fn concurrent_enrollment_with_one_token_enrolls_once(storage: &dyn Storage) {
    let by = owner(storage).await;
    mint(storage, by, "join", 3600).await;

    let (first, second) = tokio::join!(
        enroll(storage, "join", at(60), "first"),
        enroll(storage, "join", at(60), "second"),
    );
    let outcomes = [first.unwrap(), second.unwrap()];
    let enrolled = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, EnrollOutcome::Enrolled(_)))
        .count();
    assert_eq!(enrolled, 1, "{outcomes:?}");
    assert!(outcomes.contains(&EnrollOutcome::Unknown), "{outcomes:?}");
    assert_eq!(storage.daemons().await.unwrap().len(), 1);
}

pub async fn pending_token_replaces_the_current_one_on_first_use(storage: &dyn Storage) {
    let by = owner(storage).await;
    let daemon = enrolled(storage, by, "first").await;
    assert!(
        storage
            .put_pending_daemon_token(daemon.id, &TokenHash::of("second"), at(120))
            .await
            .unwrap()
    );

    // Both work until the daemon presents the new one.
    assert_eq!(authenticate(storage, "first").await, Some(daemon.id));
    assert_eq!(authenticate(storage, "first").await, Some(daemon.id));
    assert_eq!(
        actions(storage, daemon.id).await,
        [AuditAction::DaemonEnrolled]
    );

    assert_eq!(authenticate(storage, "second").await, Some(daemon.id));
    assert_eq!(authenticate(storage, "first").await, None);
    assert_eq!(authenticate(storage, "second").await, Some(daemon.id));
    assert_eq!(
        actions(storage, daemon.id).await,
        [AuditAction::DaemonEnrolled, AuditAction::DaemonTokenRotated]
    );
    let rotated = storage
        .audit_events_for_subject(&AuditSubject::Daemon(daemon.id))
        .await
        .unwrap();
    assert_eq!(rotated.len(), 1);
    assert_eq!(rotated[0].actor, AuditActor::Daemon(daemon.id));
}

pub async fn a_new_pending_token_replaces_an_earlier_one(storage: &dyn Storage) {
    let by = owner(storage).await;
    let daemon = enrolled(storage, by, "first").await;
    for pending in ["second", "third"] {
        assert!(
            storage
                .put_pending_daemon_token(daemon.id, &TokenHash::of(pending), at(120))
                .await
                .unwrap()
        );
    }
    assert_eq!(authenticate(storage, "second").await, None);
    assert_eq!(authenticate(storage, "first").await, Some(daemon.id));
    assert_eq!(authenticate(storage, "third").await, Some(daemon.id));
    assert_eq!(authenticate(storage, "first").await, None);
    assert!(
        !storage
            .put_pending_daemon_token(DaemonId::generate(), &TokenHash::of("x"), at(120))
            .await
            .unwrap()
    );
}

pub async fn concurrent_use_of_a_pending_token_rotates_once(storage: &dyn Storage) {
    let by = owner(storage).await;
    let daemon = enrolled(storage, by, "first").await;
    storage
        .put_pending_daemon_token(daemon.id, &TokenHash::of("second"), at(120))
        .await
        .unwrap();

    let (one, two) = tokio::join!(
        authenticate(storage, "second"),
        authenticate(storage, "second")
    );
    assert_eq!((one, two), (Some(daemon.id), Some(daemon.id)));
    assert_eq!(
        actions(storage, daemon.id).await,
        [AuditAction::DaemonEnrolled, AuditAction::DaemonTokenRotated]
    );
}

pub async fn revoked_daemon_loses_its_tokens(storage: &dyn Storage) {
    let by = owner(storage).await;
    let daemon = enrolled(storage, by, "first").await;
    let other = enrolled(storage, by, "other").await;
    storage
        .put_pending_daemon_token(daemon.id, &TokenHash::of("second"), at(120))
        .await
        .unwrap();

    let RevokeOutcome::Revoked(revoked) =
        storage.revoke_daemon(daemon.id, by, at(300)).await.unwrap()
    else {
        panic!("expected a revocation");
    };
    assert_eq!(revoked.revoked_at, Some(at(300)));
    assert_eq!(
        storage.daemon(daemon.id).await.unwrap(),
        Some(revoked.clone())
    );
    assert_eq!(authenticate(storage, "first").await, None);
    assert_eq!(authenticate(storage, "second").await, None);
    assert!(
        !storage
            .put_pending_daemon_token(daemon.id, &TokenHash::of("third"), at(301))
            .await
            .unwrap()
    );
    assert_eq!(authenticate(storage, "third").await, None);
    // Another daemon keeps working.
    assert_eq!(authenticate(storage, "other").await, Some(other.id));

    assert_eq!(
        storage.revoke_daemon(daemon.id, by, at(400)).await.unwrap(),
        RevokeOutcome::AlreadyRevoked(revoked.clone())
    );
    assert_eq!(
        storage
            .revoke_daemon(DaemonId::generate(), by, at(400))
            .await
            .unwrap(),
        RevokeOutcome::Unknown
    );

    let events: Vec<AuditEvent> = storage.audit_events_for_daemon(daemon.id).await.unwrap();
    let last = events.last().unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(last.action, AuditAction::DaemonRevoked);
    assert_eq!(last.actor, AuditActor::User(by));
    assert_eq!(last.subject, AuditSubject::Daemon(daemon.id));
    assert_eq!(
        storage.daemons().await.unwrap(),
        vec![revoked, other],
        "listed in enrollment order"
    );
}

pub async fn revocation_is_never_before_enrollment(storage: &dyn Storage) {
    let by = owner(storage).await;
    let daemon = enrolled(storage, by, "first").await;
    let RevokeOutcome::Revoked(revoked) =
        storage.revoke_daemon(daemon.id, by, at(0)).await.unwrap()
    else {
        panic!("expected a revocation");
    };
    assert_eq!(revoked.revoked_at, Some(daemon.enrolled_at));
}

pub async fn join_token_for_an_unknown_user_is_rejected(storage: &dyn Storage) {
    let token = JoinToken {
        id: JoinTokenId::generate(),
        hash: TokenHash::of("join"),
        created_by: UserId::generate(),
        created_at: at(0),
        expires_at: at(3600),
    };
    let error = storage.create_join_token(&token).await.unwrap_err();
    assert!(
        matches!(&error, StorageError::Query(query)
            if query.as_database_error().is_some_and(|db| db.is_foreign_key_violation())),
        "{error}"
    );
    assert_eq!(
        enroll(storage, "join", at(60), "token").await.unwrap(),
        EnrollOutcome::Unknown
    );
    let all = storage
        .audit_events_between(UNIX_EPOCH..SystemTime::now() + Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        all,
        Vec::new(),
        "the audit event rolled back with the token"
    );
}

pub async fn daemon_name_is_optional_and_never_empty(storage: &dyn Storage) {
    let by = owner(storage).await;
    for (join, name, token) in [("a", None, "ta"), ("b", Some("Zoë's 李 box"), "tb")] {
        mint(storage, by, join, 3600).await;
        let outcome = storage
            .enroll_daemon(
                &TokenHash::of(join),
                at(60),
                NewDaemon {
                    tenant: TENANT,
                    name,
                    token: &TokenHash::of(token),
                },
            )
            .await
            .unwrap();
        let EnrollOutcome::Enrolled(daemon) = outcome else {
            panic!("expected an enrollment");
        };
        assert_eq!(daemon.name.as_deref(), name);
    }

    mint(storage, by, "c", 3600).await;
    let refused = storage
        .enroll_daemon(
            &TokenHash::of("c"),
            at(60),
            NewDaemon {
                tenant: TENANT,
                name: Some(""),
                token: &TokenHash::of("tc"),
            },
        )
        .await;
    assert!(refused.is_err(), "{refused:?}");
    // The failed enrollment rolled back, so its join token is still pending.
    assert!(matches!(
        enroll(storage, "c", at(60), "tc").await.unwrap(),
        EnrollOutcome::Enrolled(_)
    ));
}

pub async fn daemons_and_tokens_survive_reopen(fixture: &impl Fixture) {
    let first = fixture.open().await;
    let by = owner(&first).await;
    let daemon = enrolled(&first, by, "first").await;
    first
        .put_pending_daemon_token(daemon.id, &TokenHash::of("second"), at(120))
        .await
        .unwrap();
    mint(&first, by, "join", 3600).await;
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(second.daemons().await.unwrap(), vec![daemon.clone()]);
    assert_eq!(authenticate(&second, "second").await, Some(daemon.id));
    assert_eq!(authenticate(&second, "first").await, None);
    assert!(matches!(
        enroll(&second, "join", at(60), "third").await.unwrap(),
        EnrollOutcome::Enrolled(_)
    ));
    second.close().await;
}
