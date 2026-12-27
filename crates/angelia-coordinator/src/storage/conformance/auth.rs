//! Conformance cases for [`AuthStorage`] under ADR 0039.
//!
//! [`super::storage_tests!`] calls [`auth_storage_tests!`], so a backend that
//! runs the shared storage tests runs these too, in a nested `auth` module.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Fixture;
use crate::storage::audit::conformance::{RawStatement, refuse_action};
use crate::storage::{
    AuditAction, AuditActor, AuditSubject, AuthStorage as _, BootstrapOutcome, BootstrapToken,
    Identity, Storage, StorageError, TokenHash, UserId,
};
use crate::tenant;

/// Expands to one test per case, each against a fresh fixture.
macro_rules! auth_storage_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod auth {
            $crate::storage::conformance::auth::auth_storage_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_owner_and_no_bootstrap_token,
                bootstrap_token_is_stored_and_replaced,
                bootstrap_completes_once_and_creates_the_owner,
                mismatched_bootstrap_token_is_refused_and_kept,
                expired_bootstrap_token_is_refused_and_deleted,
                bootstrap_without_a_token_is_refused,
                bootstrap_rolls_back_when_the_identity_is_taken,
                password_hash_must_be_argon2id,
                password_hash_prefix_is_case_sensitive,
                concurrent_bootstrap_completes_once,
                local_password_is_none_without_one,
                session_is_found_until_it_expires,
                a_time_inside_a_microsecond_rounds_up,
                unknown_session_is_none,
                session_for_an_unknown_user_is_rejected,
                sessions_are_deleted_one_by_one_and_when_expired,
                logout_appends_its_event_only_for_a_valid_session,
                a_failed_audit_write_keeps_the_session,
            );
            $crate::storage::conformance::auth::auth_storage_tests!(
                @fixture $fixture [$(#[$meta])*];
                owner_and_sessions_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::conformance::auth::auth_storage_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::conformance::auth::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::conformance::auth::auth_storage_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::conformance::auth::$case(&fixture).await;
        }
    };
}

pub(crate) use auth_storage_tests;

/// A PHC string of the right shape. Storage does not parse it.
const PASSWORD_HASH: &str = "$argon2id$v=19$m=65536,t=3,p=4$c2FsdHNhbHRzYWx0c2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

/// A fixed start time in whole seconds, so every derived time is whole microseconds.
fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

/// The address every logout in these cases comes from.
const CLIENT: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));

fn at(offset: u64) -> SystemTime {
    t0() + Duration::from_secs(offset)
}

fn token(name: &str, expires_in: u64) -> BootstrapToken {
    BootstrapToken {
        hash: TokenHash::of(name),
        issued_at: t0(),
        expires_at: at(expires_in),
    }
}

fn owner() -> Identity {
    Identity::local("owner")
}

async fn complete(
    storage: &dyn Storage,
    presented: &str,
    now: SystemTime,
) -> Result<BootstrapOutcome, StorageError> {
    storage
        .complete_bootstrap(
            &TokenHash::of(presented),
            now,
            &owner(),
            Some("Owner"),
            PASSWORD_HASH,
        )
        .await
}

pub async fn fresh_storage_has_no_owner_and_no_bootstrap_token(storage: &dyn Storage) {
    assert!(!storage.owner_exists().await.unwrap());
    assert_eq!(storage.bootstrap_token().await.unwrap(), None);
    assert_eq!(storage.local_password(&owner()).await.unwrap(), None);
}

pub async fn bootstrap_token_is_stored_and_replaced(storage: &dyn Storage) {
    let first = token("first", 3600);
    storage.put_bootstrap_token(&first).await.unwrap();
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(first));

    let second = BootstrapToken {
        hash: TokenHash::of("second"),
        issued_at: at(10),
        expires_at: at(7200),
    };
    storage.put_bootstrap_token(&second).await.unwrap();
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(second));

    // The replaced token no longer completes the bootstrap.
    assert_eq!(
        complete(storage, "first", at(20)).await.unwrap(),
        BootstrapOutcome::Mismatch
    );
}

pub async fn bootstrap_completes_once_and_creates_the_owner(storage: &dyn Storage) {
    storage
        .put_bootstrap_token(&token("token", 3600))
        .await
        .unwrap();

    let BootstrapOutcome::Completed(user) = complete(storage, "token", at(60)).await.unwrap()
    else {
        panic!("expected the bootstrap to complete");
    };

    assert_eq!(user.identity, owner());
    assert_eq!(user.display_name.as_deref(), Some("Owner"));
    assert_eq!(user.id.as_uuid().get_version_num(), 7);
    assert_eq!(storage.user(user.id).await.unwrap(), Some(user.clone()));
    assert_eq!(storage.users().await.unwrap(), vec![user.clone()]);
    assert!(storage.owner_exists().await.unwrap());
    assert_eq!(storage.bootstrap_token().await.unwrap(), None);
    assert_eq!(
        storage.local_password(&owner()).await.unwrap(),
        Some((user.clone(), PASSWORD_HASH.to_owned()))
    );

    // A second use finds the owner, even with a fresh token pending.
    assert_eq!(
        complete(storage, "token", at(61)).await.unwrap(),
        BootstrapOutcome::OwnerExists
    );
    storage
        .put_bootstrap_token(&token("again", 3600))
        .await
        .unwrap();
    assert_eq!(
        complete(storage, "again", at(62)).await.unwrap(),
        BootstrapOutcome::OwnerExists
    );
    assert_eq!(storage.users().await.unwrap(), vec![user]);
}

pub async fn mismatched_bootstrap_token_is_refused_and_kept(storage: &dyn Storage) {
    let pending = token("token", 3600);
    storage.put_bootstrap_token(&pending).await.unwrap();

    assert_eq!(
        complete(storage, "wrong", at(60)).await.unwrap(),
        BootstrapOutcome::Mismatch
    );
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(pending));
    assert!(!storage.owner_exists().await.unwrap());
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn expired_bootstrap_token_is_refused_and_deleted(storage: &dyn Storage) {
    storage
        .put_bootstrap_token(&token("token", 3600))
        .await
        .unwrap();

    // A token is expired from the second its expiry names.
    assert_eq!(
        complete(storage, "token", at(3600)).await.unwrap(),
        BootstrapOutcome::Expired
    );
    assert_eq!(storage.bootstrap_token().await.unwrap(), None);
    assert!(!storage.owner_exists().await.unwrap());
    assert_eq!(storage.users().await.unwrap(), Vec::new());

    // Once deleted it is not pending at all.
    assert_eq!(
        complete(storage, "token", at(0)).await.unwrap(),
        BootstrapOutcome::NoToken
    );
}

pub async fn bootstrap_without_a_token_is_refused(storage: &dyn Storage) {
    assert_eq!(
        complete(storage, "token", at(0)).await.unwrap(),
        BootstrapOutcome::NoToken
    );
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn bootstrap_rolls_back_when_the_identity_is_taken(storage: &dyn Storage) {
    let existing = storage.create_user(&owner(), None).await.unwrap();
    let pending = token("token", 3600);
    storage.put_bootstrap_token(&pending).await.unwrap();

    let error = complete(storage, "token", at(60)).await.unwrap_err();

    assert!(matches!(error, StorageError::UserExists(_)), "{error}");
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(pending));
    assert!(!storage.owner_exists().await.unwrap());
    assert_eq!(storage.local_password(&owner()).await.unwrap(), None);
    assert_eq!(storage.users().await.unwrap(), vec![existing]);
}

pub async fn password_hash_must_be_argon2id(storage: &dyn Storage) {
    let pending = token("token", 3600);
    storage.put_bootstrap_token(&pending).await.unwrap();

    for hash in ["", "$argon2i$v=19$m=65536,t=3,p=4$c2FsdA$aGFzaA", "plain"] {
        let result = storage
            .complete_bootstrap(&pending.hash, at(60), &owner(), None, hash)
            .await;
        assert!(result.is_err(), "{hash:?} was stored: {result:?}");
    }
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(pending));
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn password_hash_prefix_is_case_sensitive(storage: &dyn Storage) {
    // The column check compares bytes, so an upper-case algorithm name is
    // not an Argon2id PHC string and never reaches `local_passwords`.
    let pending = token("token", 3600);
    storage.put_bootstrap_token(&pending).await.unwrap();

    let hash = PASSWORD_HASH.replacen("$argon2id$", "$ARGON2ID$", 1);
    let error = storage
        .complete_bootstrap(&pending.hash, at(60), &owner(), None, &hash)
        .await
        .unwrap_err();

    assert!(
        matches!(&error, StorageError::Query(query)
            if query.as_database_error().is_some_and(|db| db.is_check_violation())),
        "{error}"
    );
    assert_eq!(storage.bootstrap_token().await.unwrap(), Some(pending));
    assert!(!storage.owner_exists().await.unwrap());
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn concurrent_bootstrap_completes_once(storage: &dyn Storage) {
    storage
        .put_bootstrap_token(&token("token", 3600))
        .await
        .unwrap();

    let (first, second) = tokio::join!(
        complete(storage, "token", at(60)),
        complete(storage, "token", at(60)),
    );
    let outcomes = [first.unwrap(), second.unwrap()];

    let completed = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, BootstrapOutcome::Completed(_)))
        .count();
    assert_eq!(completed, 1, "{outcomes:?}");
    assert!(
        outcomes.contains(&BootstrapOutcome::OwnerExists),
        "{outcomes:?}"
    );
    assert_eq!(storage.users().await.unwrap().len(), 1);
}

pub async fn local_password_is_none_without_one(storage: &dyn Storage) {
    let oidc = Identity::new("https://accounts.example.com", "owner");
    storage.create_user(&oidc, None).await.unwrap();
    storage.create_user(&owner(), None).await.unwrap();

    assert_eq!(storage.local_password(&oidc).await.unwrap(), None);
    assert_eq!(storage.local_password(&owner()).await.unwrap(), None);
    assert_eq!(
        storage
            .local_password(&Identity::local("nobody"))
            .await
            .unwrap(),
        None
    );
    assert!(!storage.owner_exists().await.unwrap());
}

pub async fn session_is_found_until_it_expires(storage: &dyn Storage) {
    let user = storage.create_user(&owner(), None).await.unwrap();
    let hash = TokenHash::of("session");
    storage
        .create_session(&hash, user.id, t0(), at(3600))
        .await
        .unwrap();

    let session = storage.session(&hash, at(3599)).await.unwrap().unwrap();
    assert_eq!(session.user, user);
    assert_eq!(session.created_at, t0());
    assert_eq!(session.expires_at, at(3600));

    assert_eq!(storage.session(&hash, at(3600)).await.unwrap(), None);
    assert_eq!(storage.session(&hash, at(9999)).await.unwrap(), None);
}

pub async fn a_time_inside_a_microsecond_rounds_up(storage: &dyn Storage) {
    // ADR 0038 rounds a time inside a microsecond up, so a session is already
    // expired half a microsecond before its expiry and valid a whole one before.
    let user = storage.create_user(&owner(), None).await.unwrap();
    let hash = TokenHash::of("session");
    storage
        .create_session(&hash, user.id, t0(), at(3600))
        .await
        .unwrap();

    let half_before = at(3600) - Duration::from_nanos(500);
    let whole_before = at(3600) - Duration::from_micros(1);
    assert_eq!(storage.session(&hash, half_before).await.unwrap(), None);
    assert!(
        storage
            .session(&hash, whole_before)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        storage.delete_expired_sessions(whole_before).await.unwrap(),
        0
    );
    assert_eq!(
        storage.delete_expired_sessions(half_before).await.unwrap(),
        1
    );
}

pub async fn unknown_session_is_none(storage: &dyn Storage) {
    let user = storage.create_user(&owner(), None).await.unwrap();
    storage
        .create_session(&TokenHash::of("session"), user.id, t0(), at(3600))
        .await
        .unwrap();

    assert_eq!(
        storage
            .session(&TokenHash::of("other"), at(1))
            .await
            .unwrap(),
        None
    );
}

pub async fn session_for_an_unknown_user_is_rejected(storage: &dyn Storage) {
    let result = storage
        .create_session(
            &TokenHash::of("session"),
            UserId::generate(),
            t0(),
            at(3600),
        )
        .await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(
        storage
            .session(&TokenHash::of("session"), at(1))
            .await
            .unwrap(),
        None
    );
}

pub async fn sessions_are_deleted_one_by_one_and_when_expired(storage: &dyn Storage) {
    let user = storage.create_user(&owner(), None).await.unwrap();
    for (name, expires_in) in [("a", 100), ("b", 200), ("c", 300), ("d", 400)] {
        storage
            .create_session(&TokenHash::of(name), user.id, t0(), at(expires_in))
            .await
            .unwrap();
    }

    assert!(
        storage
            .delete_session(&TokenHash::of("d"), t0(), CLIENT)
            .await
            .unwrap()
    );
    assert!(
        !storage
            .delete_session(&TokenHash::of("d"), t0(), CLIENT)
            .await
            .unwrap()
    );

    // `a` expires at 100 and `b` at 200, so both have expired at 200.
    assert_eq!(storage.delete_expired_sessions(at(200)).await.unwrap(), 2);
    assert_eq!(storage.delete_expired_sessions(at(200)).await.unwrap(), 0);
    assert!(
        storage
            .session(&TokenHash::of("c"), at(200))
            .await
            .unwrap()
            .is_some()
    );
    // The expired rows are gone, not only hidden.
    assert!(
        !storage
            .delete_session(&TokenHash::of("a"), at(200), CLIENT)
            .await
            .unwrap()
    );
}

/// The `(actor, action, client)` of every event whose subject is the tenant,
/// which in these cases are the logout events.
async fn tenant_events(storage: &dyn Storage) -> Vec<(AuditActor, AuditAction, Option<IpAddr>)> {
    let subject = AuditSubject::Tenant(tenant::single_tenant());
    let events = storage.audit_events_for_subject(&subject).await.unwrap();
    events
        .into_iter()
        .map(|event| (event.actor, event.action, event.client))
        .collect()
}

/// Deletes the session of the token `name` at `now` and returns whether it existed.
async fn logout(storage: &dyn Storage, name: &str, now: SystemTime) -> bool {
    let hash = TokenHash::of(name);
    storage.delete_session(&hash, now, CLIENT).await.unwrap()
}

pub async fn logout_appends_its_event_only_for_a_valid_session(storage: &dyn Storage) {
    let user = storage.create_user(&owner(), None).await.unwrap();
    for (name, expires_in) in [("valid", 100), ("expired", 50)] {
        storage
            .create_session(&TokenHash::of(name), user.id, t0(), at(expires_in))
            .await
            .unwrap();
    }

    // An unknown session and one that expires at `now` are deleted without an event.
    assert!(!logout(storage, "unknown", at(50)).await);
    assert!(logout(storage, "expired", at(50)).await);
    assert_eq!(tenant_events(storage).await, Vec::new());

    // Of two logouts of one session, only the one that deletes it appends.
    assert!(logout(storage, "valid", at(50)).await);
    assert!(!logout(storage, "valid", at(50)).await);
    let logged_out = (
        AuditActor::User(user.id),
        AuditAction::LoggedOut,
        Some(CLIENT),
    );
    assert_eq!(tenant_events(storage).await, vec![logged_out]);
}

pub async fn a_failed_audit_write_keeps_the_session(storage: &(impl Storage + RawStatement)) {
    let user = storage.create_user(&owner(), None).await.unwrap();
    let hash = TokenHash::of("session");
    storage
        .create_session(&hash, user.id, t0(), at(100))
        .await
        .unwrap();

    refuse_action(storage, AuditAction::LoggedOut).await;
    let refused = storage.delete_session(&hash, at(10), CLIENT).await;
    assert!(
        matches!(refused, Err(StorageError::Query(_))),
        "{refused:?}"
    );
    let kept = storage.session(&hash, at(10)).await.unwrap();
    assert_eq!(kept.map(|session| session.user), Some(user));
    assert_eq!(tenant_events(storage).await, Vec::new());
}

pub async fn owner_and_sessions_survive_reopen(fixture: &impl Fixture) {
    let pending = token("token", 3600);
    let first = fixture.open().await;
    first.put_bootstrap_token(&pending).await.unwrap();
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(second.bootstrap_token().await.unwrap(), Some(pending));
    let BootstrapOutcome::Completed(user) = complete(&second, "token", at(60)).await.unwrap()
    else {
        panic!("expected the bootstrap to complete");
    };
    second
        .create_session(&TokenHash::of("session"), user.id, at(60), at(3600))
        .await
        .unwrap();
    second.close().await;

    let third = fixture.open().await;
    assert!(third.owner_exists().await.unwrap());
    assert_eq!(
        complete(&third, "token", at(61)).await.unwrap(),
        BootstrapOutcome::OwnerExists
    );
    let session = third
        .session(&TokenHash::of("session"), at(61))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.user, user);
    third.close().await;
}
