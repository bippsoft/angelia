//! The committer email of a landing against the user IDs of the keys that
//! may sign it, under ADR 0076.
//!
//! GitHub marks a signed commit verified only when the committer email is
//! a user ID of the signing key, so the daemon refuses a landing whose
//! committer email is not one. `gpg --list-keys --with-colons` lists the
//! user IDs from the keyring `gpg --dearmor` built, and starts no agent.
//! A revoked, expired or invalid user ID counts as none.

use std::path::Path;

use super::{LOCAL_TIMEOUT, Scratch, dearmor};
use crate::repository::{Tools, utf8};

/// The email of one usable user ID, and the primary key it belongs to.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct UserId {
    pub primary: String,
    pub email: String,
}

/// Fails unless `committer` is an email of a user ID of a key in `signers`,
/// which `landing/start` checks before it sends a signing request.
pub async fn check_committer(
    tools: &Tools,
    state: &Path,
    signers: &Path,
    committer: &str,
) -> Result<(), String> {
    let scratch = Scratch::new(state).map_err(|error| error.to_string())?;
    let keyring = scratch.0.join("signers.gpg");
    let (Ok(home), Ok(keyring), Ok(listed)) = (utf8(&scratch.0), utf8(&keyring), utf8(signers))
    else {
        return Err("a path of the committer check is not UTF-8".to_owned());
    };
    dearmor(tools, home, keyring, listed).await?;
    let ids = list(tools, home, keyring).await?;
    check(&ids, None, committer)
}

/// The usable user IDs of the keys in `keyring`.
pub(super) async fn list(tools: &Tools, home: &str, keyring: &str) -> Result<Vec<UserId>, String> {
    let args = [
        "--homedir",
        home,
        "--batch",
        "--no-tty",
        "--quiet",
        "--no-default-keyring",
        "--keyring",
        keyring,
        "--with-colons",
        "--fixed-list-mode",
        "--list-keys",
    ];
    let listing = tools
        .output_for("gpg", &args, &[], LOCAL_TIMEOUT)
        .await
        .map_err(|error| format!("the user IDs of the signers cannot be listed: {error}"))?;
    Ok(parse(&String::from_utf8_lossy(&listing)))
}

/// Fails unless `committer` is an email of a user ID of the key `primary`,
/// or of any key when `primary` is `None`. Case does not count.
pub(super) fn check(ids: &[UserId], primary: Option<&str>, committer: &str) -> Result<(), String> {
    let found = !committer.is_empty()
        && ids.iter().any(|id| {
            primary.is_none_or(|primary| id.primary == primary)
                && id.email.eq_ignore_ascii_case(committer)
        });
    match primary {
        _ if found => Ok(()),
        Some(primary) => Err(format!(
            "the committer email {committer} is not a user ID of the signing key {primary}, so GitHub would not mark the commit verified"
        )),
        None => Err(format!(
            "the committer email {committer} is not a user ID of any key in the signers file, so no signature could land the commit"
        )),
    }
}

/// The usable user IDs in a `--with-colons --fixed-list-mode` listing. The
/// first `fpr` record after a `pub` record names the primary key, and the
/// tenth field of a `uid` record holds the user ID. A user ID that holds a
/// character the listing escapes, such as a colon, matches no committer.
fn parse(listing: &str) -> Vec<UserId> {
    let mut ids = Vec::new();
    let mut primary: Option<String> = None;
    let mut after_pub = false;
    for line in listing.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        match fields[0] {
            "pub" => {
                primary = None;
                after_pub = true;
            }
            "fpr" if after_pub => {
                primary = fields.get(9).map(|fingerprint| (*fingerprint).to_owned());
                after_pub = false;
            }
            "uid" => {
                let unusable = matches!(fields.get(1), Some(&("r" | "e" | "i")));
                if let (false, Some(primary), Some(uid)) = (unusable, &primary, fields.get(9)) {
                    ids.push(UserId {
                        primary: primary.clone(),
                        email: email(uid).to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    ids
}

/// The email of a user ID, between its last `<` and the `>` after it, or
/// the whole user ID when it has no angle brackets.
fn email(uid: &str) -> &str {
    uid.rfind('<')
        .and_then(|start| {
            let rest = &uid[start + 1..];
            rest.find('>').map(|end| &rest[..end])
        })
        .unwrap_or(uid.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\
tru::1:1798530673:0:3:1:5
pub:-:255:22:A404964E54F5EEA2:1798530672:::-:::scSC:::::ed25519:::0:
fpr:::::::::A65BBF45A08DDB8F96DC1A0EA404964E54F5EEA2:
uid:-::::1798530673::0621::Second Person (work) <second@example.com>::::::::::0:
uid:-::::1798530672::4B53::Signer <Me@Example.com>::::::::::0:
uid:r::::::B0DE::Revoked <gone@example.com>::::::::::0:
uid:e::::::B0DF::Expired <old@example.com>::::::::::0:
sub:-:255:18:1111111111111111:1798530672::::::e:::::cv25519::
fpr:::::::::SUBKEYSUBKEYSUBKEYSUBKEY1111111111111111:
pub:-:255:22:B404964E54F5EEA2:1798530672:::-:::scSC:::::ed25519:::0:
fpr:::::::::OTHERPRIMARY:
uid:-::::1798530673::0622::bare@example.com::::::::::0:
";

    fn id(primary: &str, email: &str) -> UserId {
        UserId {
            primary: primary.into(),
            email: email.into(),
        }
    }

    #[test]
    fn a_listing_yields_the_usable_emails_of_each_primary_key() {
        let primary = "A65BBF45A08DDB8F96DC1A0EA404964E54F5EEA2";
        assert_eq!(
            parse(LISTING),
            [
                id(primary, "second@example.com"),
                id(primary, "Me@Example.com"),
                id("OTHERPRIMARY", "bare@example.com"),
            ]
        );
        assert!(parse("").is_empty());
    }

    #[test]
    fn the_committer_must_be_a_user_id_of_the_named_key() {
        let ids = parse(LISTING);
        let primary = Some("A65BBF45A08DDB8F96DC1A0EA404964E54F5EEA2");
        assert_eq!(check(&ids, primary, "me@example.com"), Ok(()));
        assert_eq!(check(&ids, primary, "second@example.com"), Ok(()));
        for committer in [
            "bare@example.com",
            "gone@example.com",
            "old@example.com",
            "",
        ] {
            let error = check(&ids, primary, committer).unwrap_err();
            assert!(
                error.contains("not a user ID of the signing key"),
                "{error}"
            );
        }
        assert_eq!(check(&ids, None, "bare@example.com"), Ok(()));
        let error = check(&ids, None, "stranger@example.com").unwrap_err();
        assert!(error.contains("any key in the signers file"), "{error}");
    }
}
