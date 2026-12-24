//! Conformance cases for [`PasskeyStorage`] under ADR 0050.
//!
//! [`storage_tests!`](crate::storage::conformance::storage_tests) expands
//! [`passkey_tests!`] into a nested `passkey` module, so a backend that runs
//! the storage cases runs these too. The backend type must also implement
//! [`RawStatement`], which lets a case make the audit write fail.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::storage::audit::conformance::RawStatement;
use crate::storage::conformance::Fixture;
use crate::storage::{
    AuditAction, AuditActor, AuditSubject, ChallengePurpose, Identity, Passkey, PasskeyChallenge,
    PasskeyStorage as _, Storage, StorageError, TokenHash, User, UserId,
};

/// Expands to one test per case, each against a fresh fixture.
macro_rules! passkey_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod passkey {
            $crate::storage::passkey::conformance::passkey_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_passkeys,
                passkey_is_found_with_its_user,
                duplicate_credential_id_is_rejected_and_left_unchanged,
                passkey_for_an_unknown_user_is_rejected,
                credential_id_is_between_1_and_1023_bytes,
                passkeys_are_listed_oldest_first_for_their_user,
                use_needs_the_counter_to_advance_unless_both_are_zero,
                use_of_an_unknown_passkey_changes_nothing,
                a_use_may_be_recorded_before_the_creation_time,
                a_passkey_is_removed_only_by_its_own_user,
                registration_and_removal_append_their_events,
                a_failed_audit_write_rolls_back_registration_and_removal,
                challenge_is_taken_once_with_its_purpose,
                expired_challenge_is_not_returned_and_is_deleted,
                putting_a_challenge_deletes_expired_ones_and_honors_the_limit,
                login_challenges_cannot_fill_the_room_for_registration,
                registration_challenge_for_an_unknown_user_is_rejected,
                concurrent_takes_of_one_challenge_return_it_once,
            );
            $crate::storage::passkey::conformance::passkey_tests!(
                @fixture $fixture [$(#[$meta])*];
                passkeys_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::passkey::conformance::passkey_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::passkey::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::passkey::conformance::passkey_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::passkey::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use passkey_tests;

/// The address every request in these cases comes from.
const CLIENT: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));

/// A fixed start time in whole seconds, so every derived time is whole microseconds.
fn at(offset: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset)
}

async fn user(storage: &dyn Storage, subject: &str) -> User {
    storage
        .create_user(&Identity::local(subject), None)
        .await
        .unwrap()
}

fn passkey(user: UserId, id: &[u8], created_at: SystemTime) -> Passkey {
    Passkey {
        credential_id: id.to_vec(),
        user,
        public_key: vec![0xa5, 0x01, 0x02, 0x03, 0x26],
        sign_count: 0,
        created_at,
        last_used_at: None,
    }
}

fn challenge(text: &str, purpose: ChallengePurpose, created_at: SystemTime) -> PasskeyChallenge {
    PasskeyChallenge {
        hash: TokenHash::of(text),
        purpose,
        created_at,
        expires_at: created_at + Duration::from_secs(300),
    }
}

pub async fn fresh_storage_has_no_passkeys(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    assert_eq!(storage.passkeys(owner.id).await.unwrap(), Vec::new());
    assert_eq!(storage.passkey(b"credential").await.unwrap(), None);
    assert_eq!(
        storage
            .take_passkey_challenge(&TokenHash::of("challenge"), at(0))
            .await
            .unwrap(),
        None
    );
}

pub async fn passkey_is_found_with_its_user(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let mut stored = passkey(owner.id, b"credential", at(0));
    stored.sign_count = u32::MAX;
    stored.public_key = (0..=255).collect();
    storage.add_passkey(&stored, CLIENT).await.unwrap();

    assert_eq!(
        storage.passkey(b"credential").await.unwrap(),
        Some((owner.clone(), stored.clone()))
    );
    assert_eq!(storage.passkeys(owner.id).await.unwrap(), vec![stored]);
    // Credential ids are compared as bytes.
    assert_eq!(storage.passkey(b"Credential").await.unwrap(), None);
}

pub async fn duplicate_credential_id_is_rejected_and_left_unchanged(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let other = user(storage, "other").await;
    let first = passkey(owner.id, b"credential", at(0));
    storage.add_passkey(&first, CLIENT).await.unwrap();

    let error = storage
        .add_passkey(&passkey(other.id, b"credential", at(1)), CLIENT)
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::PasskeyExists), "{error}");
    assert_eq!(
        storage.passkey(b"credential").await.unwrap(),
        Some((owner, first))
    );
    assert_eq!(storage.passkeys(other.id).await.unwrap(), Vec::new());
}

pub async fn passkey_for_an_unknown_user_is_rejected(storage: &dyn Storage) {
    let error = storage
        .add_passkey(&passkey(UserId::generate(), b"credential", at(0)), CLIENT)
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::Query(_)), "{error}");
    assert_eq!(storage.passkey(b"credential").await.unwrap(), None);
}

pub async fn credential_id_is_between_1_and_1023_bytes(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    for id in [vec![0u8; 1], vec![7u8; 1023]] {
        storage
            .add_passkey(&passkey(owner.id, &id, at(0)), CLIENT)
            .await
            .unwrap();
        assert!(storage.passkey(&id).await.unwrap().is_some());
    }
    for id in [Vec::new(), vec![9u8; 1024]] {
        let error = storage
            .add_passkey(&passkey(owner.id, &id, at(0)), CLIENT)
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::Query(_)), "{error}");
    }
    assert_eq!(storage.passkeys(owner.id).await.unwrap().len(), 2);
}

pub async fn passkeys_are_listed_oldest_first_for_their_user(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let other = user(storage, "other").await;
    let newer = passkey(owner.id, b"newer", at(20));
    let older = passkey(owner.id, b"older", at(10));
    // Two created in the same microsecond are ordered by credential id.
    let tie_b = passkey(owner.id, b"tie-b", at(15));
    let tie_a = passkey(owner.id, b"tie-a", at(15));
    for stored in [&newer, &older, &tie_b, &tie_a] {
        storage.add_passkey(stored, CLIENT).await.unwrap();
    }
    storage
        .add_passkey(&passkey(other.id, b"elsewhere", at(0)), CLIENT)
        .await
        .unwrap();

    assert_eq!(
        storage.passkeys(owner.id).await.unwrap(),
        vec![older, tie_a, tie_b, newer]
    );
}

pub async fn use_needs_the_counter_to_advance_unless_both_are_zero(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    storage
        .add_passkey(&passkey(owner.id, b"zero", at(0)), CLIENT)
        .await
        .unwrap();
    storage
        .add_passkey(&passkey(owner.id, b"counting", at(0)), CLIENT)
        .await
        .unwrap();

    // An authenticator without a counter reports 0 every time.
    assert!(storage.use_passkey(b"zero", 0, at(1)).await.unwrap());
    assert!(storage.use_passkey(b"zero", 0, at(2)).await.unwrap());
    let (_, zero) = storage.passkey(b"zero").await.unwrap().unwrap();
    assert_eq!((zero.sign_count, zero.last_used_at), (0, Some(at(2))));

    assert!(storage.use_passkey(b"counting", 5, at(3)).await.unwrap());
    for stale in [5, 4, 0] {
        assert!(
            !storage
                .use_passkey(b"counting", stale, at(4))
                .await
                .unwrap(),
            "{stale}"
        );
    }
    let (_, counting) = storage.passkey(b"counting").await.unwrap().unwrap();
    assert_eq!(
        (counting.sign_count, counting.last_used_at),
        (5, Some(at(3)))
    );
    assert!(
        storage
            .use_passkey(b"counting", u32::MAX, at(5))
            .await
            .unwrap()
    );
    let (_, counting) = storage.passkey(b"counting").await.unwrap().unwrap();
    assert_eq!(counting.sign_count, u32::MAX);
}

pub async fn use_of_an_unknown_passkey_changes_nothing(storage: &dyn Storage) {
    assert!(!storage.use_passkey(b"missing", 1, at(0)).await.unwrap());
}

/// Clocks of two replicas can disagree, so a login may record a time before
/// the one its registration recorded on another replica.
pub async fn a_use_may_be_recorded_before_the_creation_time(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    storage
        .add_passkey(&passkey(owner.id, b"key", at(10)), CLIENT)
        .await
        .unwrap();
    assert!(storage.use_passkey(b"key", 1, at(9)).await.unwrap());
    let (_, used) = storage.passkey(b"key").await.unwrap().unwrap();
    assert_eq!((used.created_at, used.last_used_at), (at(10), Some(at(9))));
}

pub async fn a_passkey_is_removed_only_by_its_own_user(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let other = user(storage, "other").await;
    for id in [b"first", b"other"] {
        storage
            .add_passkey(&passkey(owner.id, id, at(0)), CLIENT)
            .await
            .unwrap();
    }

    // Another user's id and an unknown id change nothing.
    assert!(
        !storage
            .remove_passkey(other.id, b"first", CLIENT)
            .await
            .unwrap()
    );
    assert!(
        !storage
            .remove_passkey(owner.id, b"missing", CLIENT)
            .await
            .unwrap()
    );
    assert_eq!(storage.passkeys(owner.id).await.unwrap().len(), 2);

    assert!(
        storage
            .remove_passkey(owner.id, b"first", CLIENT)
            .await
            .unwrap()
    );
    assert_eq!(storage.passkey(b"first").await.unwrap(), None);
    assert!(!storage.use_passkey(b"first", 1, at(1)).await.unwrap());
    let left: Vec<_> = storage
        .passkeys(owner.id)
        .await
        .unwrap()
        .into_iter()
        .map(|passkey| passkey.credential_id)
        .collect();
    assert_eq!(left, vec![b"other".to_vec()]);
    assert!(
        !storage
            .remove_passkey(owner.id, b"first", CLIENT)
            .await
            .unwrap()
    );
}

/// The `(actor, action, client)` of every event whose subject is the passkey `id`.
async fn passkey_events(
    storage: &dyn Storage,
    id: &[u8],
) -> Vec<(AuditActor, AuditAction, Option<IpAddr>)> {
    let subject = AuditSubject::Passkey(id.to_vec());
    let events = storage.audit_events_for_subject(&subject).await.unwrap();
    events
        .into_iter()
        .map(|event| (event.actor, event.action, event.client))
        .collect()
}

pub async fn registration_and_removal_append_their_events(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let other = user(storage, "other").await;
    let actor = AuditActor::User(owner.id);
    storage
        .add_passkey(&passkey(owner.id, b"key", at(0)), CLIENT)
        .await
        .unwrap();
    let registered = (actor.clone(), AuditAction::PasskeyRegistered, Some(CLIENT));
    assert_eq!(
        passkey_events(storage, b"key").await,
        vec![registered.clone()]
    );

    // A refused registration and a removal that deletes nothing append nothing.
    let duplicate = storage
        .add_passkey(&passkey(other.id, b"key", at(1)), CLIENT)
        .await;
    assert!(matches!(duplicate, Err(StorageError::PasskeyExists)));
    assert!(
        !storage
            .remove_passkey(other.id, b"key", CLIENT)
            .await
            .unwrap()
    );
    assert!(
        !storage
            .remove_passkey(owner.id, b"missing", CLIENT)
            .await
            .unwrap()
    );
    assert_eq!(
        passkey_events(storage, b"key").await,
        vec![registered.clone()]
    );
    assert_eq!(passkey_events(storage, b"missing").await, Vec::new());

    assert!(
        storage
            .remove_passkey(owner.id, b"key", CLIENT)
            .await
            .unwrap()
    );
    let removed = (actor, AuditAction::PasskeyRemoved, Some(CLIENT));
    assert_eq!(
        passkey_events(storage, b"key").await,
        vec![registered, removed]
    );
}

/// Removes `action` from the lookup table that `audit_events.action`
/// references, so appending an event with it fails on every backend.
async fn refuse_action(storage: &impl RawStatement, action: AuditAction) {
    let sql = format!(
        "DELETE FROM audit_actions WHERE name = '{}'",
        action.as_str()
    );
    assert_eq!(storage.execute_raw(&sql).await.unwrap(), 1);
}

pub async fn a_failed_audit_write_rolls_back_registration_and_removal(
    storage: &(impl Storage + RawStatement),
) {
    let owner = user(storage, "owner").await;
    refuse_action(storage, AuditAction::PasskeyRegistered).await;
    let refused = storage
        .add_passkey(&passkey(owner.id, b"lost", at(0)), CLIENT)
        .await;
    assert!(
        matches!(refused, Err(StorageError::Query(_))),
        "{refused:?}"
    );
    assert_eq!(storage.passkey(b"lost").await.unwrap(), None);
    assert_eq!(passkey_events(storage, b"lost").await, Vec::new());

    let sql = "INSERT INTO audit_actions (name) VALUES ('passkey_registered')";
    assert_eq!(storage.execute_raw(sql).await.unwrap(), 1);
    let kept = passkey(owner.id, b"kept", at(0));
    storage.add_passkey(&kept, CLIENT).await.unwrap();

    refuse_action(storage, AuditAction::PasskeyRemoved).await;
    let refused = storage.remove_passkey(owner.id, b"kept", CLIENT).await;
    assert!(
        matches!(refused, Err(StorageError::Query(_))),
        "{refused:?}"
    );
    assert_eq!(
        storage.passkey(b"kept").await.unwrap(),
        Some((owner.clone(), kept))
    );
    let registered = (
        AuditActor::User(owner.id),
        AuditAction::PasskeyRegistered,
        Some(CLIENT),
    );
    assert_eq!(passkey_events(storage, b"kept").await, vec![registered]);
}

pub async fn challenge_is_taken_once_with_its_purpose(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    let registration = challenge("register", ChallengePurpose::Registration(owner.id), at(0));
    let login = challenge("login", ChallengePurpose::Authentication, at(0));
    for pending in [&registration, &login] {
        assert!(storage.put_passkey_challenge(pending, 10).await.unwrap());
    }

    for pending in [registration, login] {
        assert_eq!(
            storage
                .take_passkey_challenge(&pending.hash, at(1))
                .await
                .unwrap(),
            Some(pending)
        );
        assert_eq!(
            storage
                .take_passkey_challenge(&pending.hash, at(1))
                .await
                .unwrap(),
            None
        );
    }
}

pub async fn expired_challenge_is_not_returned_and_is_deleted(storage: &dyn Storage) {
    let pending = challenge("login", ChallengePurpose::Authentication, at(0));
    assert!(storage.put_passkey_challenge(&pending, 10).await.unwrap());

    assert_eq!(
        storage
            .take_passkey_challenge(&pending.hash, pending.expires_at)
            .await
            .unwrap(),
        None
    );
    // The expired row is gone, so even an earlier clock finds nothing.
    assert_eq!(
        storage
            .take_passkey_challenge(&pending.hash, at(0))
            .await
            .unwrap(),
        None
    );
}

pub async fn putting_a_challenge_deletes_expired_ones_and_honors_the_limit(storage: &dyn Storage) {
    let first = challenge("first", ChallengePurpose::Authentication, at(0));
    let second = challenge("second", ChallengePurpose::Authentication, at(100));
    assert!(storage.put_passkey_challenge(&first, 2).await.unwrap());
    assert!(storage.put_passkey_challenge(&second, 2).await.unwrap());

    // Both are pending, so a third is refused and nothing is stored.
    let third = challenge("third", ChallengePurpose::Authentication, at(200));
    assert!(!storage.put_passkey_challenge(&third, 2).await.unwrap());
    assert_eq!(
        storage
            .take_passkey_challenge(&third.hash, at(200))
            .await
            .unwrap(),
        None
    );

    // Once the first has expired, putting a challenge removes it and makes room.
    let fourth = challenge("fourth", ChallengePurpose::Authentication, first.expires_at);
    assert!(storage.put_passkey_challenge(&fourth, 2).await.unwrap());
    assert_eq!(
        storage
            .take_passkey_challenge(&first.hash, at(0))
            .await
            .unwrap(),
        None
    );
    for pending in [second, fourth] {
        assert_eq!(
            storage
                .take_passkey_challenge(&pending.hash, first.expires_at)
                .await
                .unwrap(),
            Some(pending)
        );
    }
}

pub async fn login_challenges_cannot_fill_the_room_for_registration(storage: &dyn Storage) {
    let owner = user(storage, "owner").await;
    for text in ["login 1", "login 2"] {
        let login = challenge(text, ChallengePurpose::Authentication, at(0));
        assert!(storage.put_passkey_challenge(&login, 2).await.unwrap());
    }
    let refused = challenge("login 3", ChallengePurpose::Authentication, at(1));
    assert!(!storage.put_passkey_challenge(&refused, 2).await.unwrap());

    // Registration challenges count apart from the two pending logins.
    let register = ChallengePurpose::Registration(owner.id);
    let first = challenge("register 1", register, at(1));
    assert!(storage.put_passkey_challenge(&first, 1).await.unwrap());
    let second = challenge("register 2", register, at(2));
    assert!(!storage.put_passkey_challenge(&second, 1).await.unwrap());
    assert_eq!(
        storage
            .take_passkey_challenge(&first.hash, at(2))
            .await
            .unwrap(),
        Some(first)
    );

    // Logins stay full while a registration is stored.
    let login = challenge("login 4", ChallengePurpose::Authentication, at(3));
    assert!(!storage.put_passkey_challenge(&login, 2).await.unwrap());
    assert!(storage.put_passkey_challenge(&second, 1).await.unwrap());
}

pub async fn registration_challenge_for_an_unknown_user_is_rejected(storage: &dyn Storage) {
    let pending = challenge(
        "register",
        ChallengePurpose::Registration(UserId::generate()),
        at(0),
    );
    let error = storage
        .put_passkey_challenge(&pending, 10)
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::Query(_)), "{error}");
}

pub async fn concurrent_takes_of_one_challenge_return_it_once(storage: &dyn Storage) {
    let pending = challenge("login", ChallengePurpose::Authentication, at(0));
    assert!(storage.put_passkey_challenge(&pending, 10).await.unwrap());

    let taken = futures_util::future::join_all(
        (0..8).map(|_| storage.take_passkey_challenge(&pending.hash, at(1))),
    )
    .await;
    let found = taken
        .into_iter()
        .filter(|outcome| outcome.as_ref().unwrap().is_some())
        .count();
    assert_eq!(found, 1);
}

pub async fn passkeys_survive_reopen(fixture: &impl Fixture) {
    let first = fixture.open().await;
    let owner = user(&first, "owner").await;
    let stored = passkey(owner.id, b"credential", at(0));
    first.add_passkey(&stored, CLIENT).await.unwrap();
    let pending = challenge("login", ChallengePurpose::Authentication, at(0));
    assert!(first.put_passkey_challenge(&pending, 10).await.unwrap());
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(
        second.passkey(b"credential").await.unwrap(),
        Some((owner, stored))
    );
    assert_eq!(
        second
            .take_passkey_challenge(&pending.hash, at(1))
            .await
            .unwrap(),
        Some(pending)
    );
    second.close().await;
}
