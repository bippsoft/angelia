//! Storage tests written against [`Storage`], so every backend runs the same cases.
//!
//! A backend's test module implements [`Fixture`] for a fresh, empty database
//! that is removed when the fixture drops, defines an async function in the
//! same module that returns one, and calls [`storage_tests!`] with that
//! function. The macro expands to one `#[tokio::test]` per case below, so each
//! case reports on its own.

use super::{Identity, LOCAL_ISSUER, Storage, StorageError, UserId};

// `AuthStorage` cases under ADR 0039.
pub(crate) mod auth;

/// A fresh database for one test, which can be opened more than once.
pub(crate) trait Fixture {
    type Backend: Storage;

    /// Opens the database and applies migrations, as a coordinator start does.
    async fn open(&self) -> Self::Backend;
}

/// Expands to one test per conformance case, each against a fresh fixture.
///
/// `$fixture` names an async function in the calling module that returns a
/// [`Fixture`]. Most cases receive the fixture opened once. Reopen cases
/// receive the fixture itself. Attributes after the fixture, such as an
/// `#[ignore]` for a backend that needs a server, are put on every case,
/// including the audit, auth, daemon, passkey and task cases.
macro_rules! storage_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod conformance {
            // The audit log cases, which also need the backend to implement `RawStatement`.
            $crate::storage::audit::conformance::audit_tests!($fixture $(, #[$meta])*);
            // The cases for `AuthStorage` under ADR 0039, in a nested `auth` module.
            $crate::storage::conformance::auth::auth_storage_tests!($fixture $(, #[$meta])*);
            // The cases for `DaemonStorage` under ADR 0045, in a nested `daemon` module.
            $crate::storage::daemon::conformance::daemon_tests!($fixture $(, #[$meta])*);
            // The cases for `PasskeyStorage` under ADR 0050, in a nested `passkey` module.
            $crate::storage::passkey::conformance::passkey_tests!($fixture $(, #[$meta])*);
            // The cases for `TaskStorage` under ADR 0054, in a nested `task` module.
            $crate::storage::task::conformance::task_tests!($fixture $(, #[$meta])*);
            // The cases for `RuleStorage` under ADR 0081, in a nested `rule` module.
            $crate::storage::rule::conformance::rule_tests!($fixture $(, #[$meta])*);

            $crate::storage::conformance::storage_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_users,
                created_user_can_be_looked_up_by_id_and_by_identity,
                unknown_user_is_none,
                issuer_and_subject_together_identify_a_user,
                duplicate_identity_is_rejected_and_left_unchanged,
                empty_issuer_or_subject_is_rejected,
                display_name_is_optional_and_keeps_unicode,
                users_are_listed_in_byte_order,
            );
            $crate::storage::conformance::storage_tests!(
                @fixture $fixture [$(#[$meta])*];
                generated_id_is_stable_across_reopen,
            );
        }
    };
    // The attributes travel as one bracketed token tree, since a list
    // captured beside the cases cannot be repeated inside their repetition.
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::conformance::storage_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::conformance::storage_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::$fixture().await;
            $crate::storage::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use storage_tests;

const ISSUER: &str = "https://accounts.example.com";

fn identity(issuer: &str, subject: &str) -> Identity {
    Identity::new(issuer, subject)
}

pub async fn fresh_storage_has_no_users(storage: &dyn Storage) {
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn created_user_can_be_looked_up_by_id_and_by_identity(storage: &dyn Storage) {
    let alice = storage
        .create_user(&identity(ISSUER, "alice"), Some("Alice"))
        .await
        .unwrap();

    assert_eq!(alice.identity, identity(ISSUER, "alice"));
    assert_eq!(alice.display_name.as_deref(), Some("Alice"));
    assert_eq!(alice.id.as_uuid().get_version_num(), 7);
    assert_eq!(storage.user(alice.id).await.unwrap(), Some(alice.clone()));
    assert_eq!(
        storage.user_by_identity(&alice.identity).await.unwrap(),
        Some(alice.clone())
    );
    assert_eq!(storage.users().await.unwrap(), vec![alice]);
}

pub async fn unknown_user_is_none(storage: &dyn Storage) {
    storage
        .create_user(&identity(ISSUER, "alice"), None)
        .await
        .unwrap();

    assert_eq!(storage.user(UserId::generate()).await.unwrap(), None);
    assert_eq!(
        storage
            .user_by_identity(&identity(ISSUER, "bob"))
            .await
            .unwrap(),
        None
    );
}

pub async fn issuer_and_subject_together_identify_a_user(storage: &dyn Storage) {
    // ADR 0011 keys identities by the pair, so one subject under two issuers is two users.
    let mut created = Vec::new();
    for identity in [
        identity(ISSUER, "owner"),
        Identity::local("owner"),
        identity(ISSUER, "other"),
    ] {
        created.push(storage.create_user(&identity, None).await.unwrap());
    }

    for (index, user) in created.iter().enumerate() {
        for other in &created[index + 1..] {
            assert_ne!(user.id, other.id);
        }
        assert_eq!(storage.user(user.id).await.unwrap().as_ref(), Some(user));
        assert_eq!(
            storage
                .user_by_identity(&user.identity)
                .await
                .unwrap()
                .as_ref(),
            Some(user)
        );
    }
    assert_eq!(
        storage
            .user_by_identity(&identity(LOCAL_ISSUER, "other"))
            .await
            .unwrap(),
        None
    );
}

pub async fn duplicate_identity_is_rejected_and_left_unchanged(storage: &dyn Storage) {
    let first = storage
        .create_user(&identity(ISSUER, "alice"), Some("First"))
        .await
        .unwrap();

    let error = storage
        .create_user(&identity(ISSUER, "alice"), Some("Second"))
        .await
        .unwrap_err();

    assert!(
        matches!(&error, StorageError::UserExists(taken) if taken == &first.identity),
        "{error}"
    );
    assert_eq!(storage.user(first.id).await.unwrap(), Some(first.clone()));
    assert_eq!(
        storage.user_by_identity(&first.identity).await.unwrap(),
        Some(first.clone())
    );
    assert_eq!(storage.users().await.unwrap(), vec![first]);
}

pub async fn empty_issuer_or_subject_is_rejected(storage: &dyn Storage) {
    for (issuer, subject) in [("", "alice"), (ISSUER, ""), ("", "")] {
        let error = storage
            .create_user(&identity(issuer, subject), None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StorageError::InvalidUser),
            "({issuer:?}, {subject:?}): {error}"
        );
    }
    assert_eq!(storage.users().await.unwrap(), Vec::new());
}

pub async fn display_name_is_optional_and_keeps_unicode(storage: &dyn Storage) {
    let unnamed = storage
        .create_user(&identity(ISSUER, "unnamed"), None)
        .await
        .unwrap();
    let named = storage
        .create_user(&identity(ISSUER, "named"), Some("Zoë Ångström 李"))
        .await
        .unwrap();

    assert_eq!(storage.user(unnamed.id).await.unwrap(), Some(unnamed));
    assert_eq!(
        storage.user(named.id).await.unwrap().unwrap().display_name,
        Some("Zoë Ångström 李".to_owned())
    );
}

pub async fn users_are_listed_in_byte_order(storage: &dyn Storage) {
    // Upper case sorts before lower case and `é` after `z` in byte order,
    // which a locale collation would order differently.
    let mut users = Vec::new();
    for identity in [
        identity(ISSUER, "zed"),
        identity(ISSUER, "Zed"),
        identity(ISSUER, "alice"),
        identity(ISSUER, "élodie"),
        Identity::local("owner"),
        identity("https://Accounts.example.com", "alice"),
    ] {
        users.push(storage.create_user(&identity, None).await.unwrap());
    }

    users.sort_by(|a, b| a.identity.cmp(&b.identity));
    assert_eq!(storage.users().await.unwrap(), users);
}

pub async fn generated_id_is_stable_across_reopen(fixture: &impl Fixture) {
    let first = fixture.open().await;
    let alice = first
        .create_user(&identity(ISSUER, "alice"), Some("Alice"))
        .await
        .unwrap();
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(second.user(alice.id).await.unwrap(), Some(alice.clone()));
    assert_eq!(
        second.user_by_identity(&alice.identity).await.unwrap(),
        Some(alice.clone())
    );
    assert!(matches!(
        second.create_user(&alice.identity, None).await,
        Err(StorageError::UserExists(_))
    ));
    assert_eq!(second.users().await.unwrap(), vec![alice]);
    second.close().await;
}
