//! The ceremonies against a software authenticator that builds responses
//! the way section 6 of the recommendation describes.

use std::path::PathBuf;

use super::key::tests::{TestKey, cbor};
use super::*;
use crate::storage::{Identity, SqliteStorage};
use crate::test_support::TempDir;

const RP_ID: &str = "angelia.example.com";
const ORIGIN: &str = "https://angelia.example.com";
/// The client address every ceremony comes from.
const CLIENT: IpAddr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1));

fn t0() -> SystemTime {
    std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

struct Harness {
    passkeys: Passkeys,
    storage: Arc<dyn Storage>,
    owner: User,
    _dir: TempDir,
}

async fn harness() -> Harness {
    let dir = TempDir::new();
    let path: PathBuf = dir.path().join("coordinator.db");
    let storage: Arc<dyn Storage> = Arc::new(SqliteStorage::open(&path).await.unwrap());
    let owner = storage
        .create_user(&Identity::local("owner"), Some("The Owner"))
        .await
        .unwrap();
    let relying_party = RelyingParty {
        id: RP_ID.to_owned(),
        origins: vec![ORIGIN.to_owned()],
    };
    Harness {
        passkeys: Passkeys::new(Arc::clone(&storage), relying_party),
        storage,
        owner,
        _dir: dir,
    }
}

/// One credential on a software authenticator, with the settings a test
/// changes to make a response wrong in one way.
struct Authenticator {
    key: TestKey,
    credential_id: Vec<u8>,
    user_handle: Vec<u8>,
    sign_count: u32,
    flags: u8,
    rp_id: String,
    origin: String,
    kind: Option<&'static str>,
    cross_origin: bool,
}

impl Authenticator {
    fn new(key: TestKey) -> Self {
        let mut credential_id = vec![0u8; 16];
        getrandom::fill(&mut credential_id).unwrap();
        Self {
            key,
            credential_id,
            user_handle: Vec::new(),
            sign_count: 0,
            flags: USER_PRESENT | USER_VERIFIED,
            rp_id: RP_ID.to_owned(),
            origin: ORIGIN.to_owned(),
            kind: None,
            cross_origin: false,
        }
    }

    fn client_data(&self, kind: &str, challenge: &Base64Url) -> Vec<u8> {
        let mut data = serde_json::json!({
            "type": self.kind.unwrap_or(kind),
            "challenge": Base64UrlUnpadded::encode_string(&challenge.0),
            "origin": self.origin,
            "crossOrigin": self.cross_origin,
        });
        if self.cross_origin {
            data["topOrigin"] = serde_json::json!("https://framing.example");
        }
        serde_json::to_vec(&data).unwrap()
    }

    fn authenticator_data(&self, attested: bool) -> Vec<u8> {
        let mut data = Sha256::digest(self.rp_id.as_bytes()).to_vec();
        let flags = if attested {
            self.flags | ATTESTED_CREDENTIAL_DATA
        } else {
            self.flags
        };
        data.push(flags);
        data.extend(self.sign_count.to_be_bytes());
        if attested {
            data.extend([0u8; 16]);
            data.extend(
                u16::try_from(self.credential_id.len())
                    .unwrap()
                    .to_be_bytes(),
            );
            data.extend(&self.credential_id);
            data.extend(self.key.cose());
        }
        data
    }

    fn create(&mut self, options: &CreationOptions) -> RegistrationResponse {
        self.create_with(options, Value::from("none"), Value::Map(vec![]))
    }

    /// A registration response whose attestation object names `fmt` and
    /// carries `statement`.
    fn create_with(
        &mut self,
        options: &CreationOptions,
        fmt: Value,
        statement: Value,
    ) -> RegistrationResponse {
        self.user_handle = options.user.id.0.clone();
        let attestation = Value::Map(vec![
            (Value::from("fmt"), fmt),
            (Value::from("attStmt"), statement),
            (
                Value::from("authData"),
                Value::Bytes(self.authenticator_data(true)),
            ),
        ]);
        RegistrationResponse {
            id: Base64UrlUnpadded::encode_string(&self.credential_id),
            raw_id: Base64Url(self.credential_id.clone()),
            kind: "public-key".to_owned(),
            response: AttestationResponse {
                client_data_json: Base64Url(
                    self.client_data("webauthn.create", &options.challenge),
                ),
                attestation_object: Base64Url(cbor(&attestation)),
            },
        }
    }

    fn get(&self, options: &RequestOptions) -> AuthenticationResponse {
        self.get_with(options, false)
    }

    /// A login response, with the credential in its authenticator data when
    /// `attested` is set, signed as a real authenticator would sign it.
    fn get_with(&self, options: &RequestOptions, attested: bool) -> AuthenticationResponse {
        let client_data_json = self.client_data("webauthn.get", &options.challenge);
        let authenticator_data = self.authenticator_data(attested);
        let mut signed = authenticator_data.clone();
        signed.extend(Sha256::digest(&client_data_json));
        AuthenticationResponse {
            id: Base64UrlUnpadded::encode_string(&self.credential_id),
            raw_id: Base64Url(self.credential_id.clone()),
            kind: "public-key".to_owned(),
            response: AssertionResponse {
                client_data_json: Base64Url(client_data_json),
                authenticator_data: Base64Url(authenticator_data),
                signature: Base64Url(self.key.sign(&signed)),
                user_handle: Some(Base64Url(self.user_handle.clone())),
            },
        }
    }
}

async fn registered(harness: &Harness, key: TestKey) -> Authenticator {
    let mut authenticator = Authenticator::new(key);
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let response = authenticator.create(&options);
    harness
        .passkeys
        .register(&harness.owner, &response, CLIENT, t0())
        .await
        .unwrap();
    authenticator
}

async fn log_in(harness: &Harness, authenticator: &Authenticator) -> Result<User, PasskeyError> {
    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let response = authenticator.get(&options);
    harness.passkeys.authenticate(&response, CLIENT, t0()).await
}

#[tokio::test]
async fn registration_options_require_a_discoverable_verified_credential() {
    let harness = harness().await;
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let json = serde_json::to_value(&options).unwrap();

    assert_eq!(
        json["rp"],
        serde_json::json!({"id": RP_ID, "name": "Angelia"})
    );
    assert_eq!(json["user"]["name"], "owner");
    assert_eq!(json["user"]["displayName"], "The Owner");
    assert_eq!(
        Base64UrlUnpadded::decode_vec(json["user"]["id"].as_str().unwrap()).unwrap(),
        harness.owner.id.as_uuid().as_bytes()
    );
    assert_eq!(options.challenge.0.len(), CHALLENGE_BYTES);
    assert_eq!(
        json["pubKeyCredParams"],
        serde_json::json!([
            {"type": "public-key", "alg": -7},
            {"type": "public-key", "alg": -8},
            {"type": "public-key", "alg": -257},
        ])
    );
    assert_eq!(
        json["authenticatorSelection"],
        serde_json::json!({
            "residentKey": "required",
            "requireResidentKey": true,
            "userVerification": "required",
        })
    );
    assert_eq!(json["attestation"], "none");
    assert_eq!(json["timeout"], 300_000);
    assert_eq!(json["excludeCredentials"], serde_json::json!([]));
}

#[tokio::test]
async fn each_algorithm_registers_and_logs_in() {
    let harness = harness().await;
    for key in [TestKey::es256(), TestKey::ed25519(), TestKey::rs256()] {
        let authenticator = registered(&harness, key).await;
        assert_eq!(
            log_in(&harness, &authenticator).await.unwrap(),
            harness.owner
        );
    }
    let stored = harness.passkeys.list(&harness.owner).await.unwrap();
    assert_eq!(stored.len(), 3);
    assert!(
        stored
            .iter()
            .all(|passkey| passkey.last_used_at == Some(t0()))
    );

    // The next registration excludes all three.
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let excluded: Vec<_> = options
        .exclude_credentials
        .iter()
        .map(|d| d.id.0.clone())
        .collect();
    let ids: Vec<_> = stored.iter().map(|p| p.credential_id.clone()).collect();
    assert_eq!(excluded, ids);
}

#[tokio::test]
async fn login_options_name_no_credential_and_require_verification() {
    let harness = harness().await;
    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let json = serde_json::to_value(&options).unwrap();
    assert_eq!(json["rpId"], RP_ID);
    assert_eq!(json["allowCredentials"], serde_json::json!([]));
    assert_eq!(json["userVerification"], "required");
}

#[tokio::test]
async fn a_challenge_answers_once() {
    let harness = harness().await;
    let authenticator = registered(&harness, TestKey::es256()).await;
    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let response = authenticator.get(&options);
    harness
        .passkeys
        .authenticate(&response, CLIENT, t0())
        .await
        .unwrap();
    assert!(matches!(
        harness.passkeys.authenticate(&response, CLIENT, t0()).await,
        Err(PasskeyError::UnknownChallenge)
    ));
}

#[tokio::test]
async fn an_expired_challenge_is_refused() {
    let harness = harness().await;
    let authenticator = registered(&harness, TestKey::es256()).await;
    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let response = authenticator.get(&options);
    assert!(matches!(
        harness
            .passkeys
            .authenticate(&response, CLIENT, t0() + CHALLENGE_LIFETIME)
            .await,
        Err(PasskeyError::UnknownChallenge)
    ));
}

#[tokio::test]
async fn a_challenge_serves_only_its_own_ceremony_and_user() {
    let harness = harness().await;
    let mut authenticator = Authenticator::new(TestKey::es256());

    // A login challenge cannot register a passkey.
    let login = harness.passkeys.login_options(t0()).await.unwrap();
    let mut response = authenticator.create(&CreationOptions {
        challenge: login.challenge.clone(),
        ..harness
            .passkeys
            .registration_options(&harness.owner, t0())
            .await
            .unwrap()
    });
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::WrongCeremony)
    ));

    // A registration challenge for one user cannot add a passkey to another.
    let other = harness
        .storage
        .create_user(&Identity::local("other"), None)
        .await
        .unwrap();
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    response = authenticator.create(&options);
    assert!(matches!(
        harness
            .passkeys
            .register(&other, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::WrongCeremony)
    ));
    assert_eq!(
        harness.passkeys.list(&harness.owner).await.unwrap(),
        Vec::new()
    );
}

/// Changes an authenticator so that its responses are wrong in one way.
type Spoil = fn(&mut Authenticator);

/// Registers with an authenticator changed by `spoil` and expects a refusal.
async fn refused_registration(spoil: impl FnOnce(&mut Authenticator)) -> PasskeyError {
    let harness = harness().await;
    let mut authenticator = Authenticator::new(TestKey::es256());
    spoil(&mut authenticator);
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let response = authenticator.create(&options);
    let error = harness
        .passkeys
        .register(&harness.owner, &response, CLIENT, t0())
        .await
        .unwrap_err();
    assert_eq!(
        harness.passkeys.list(&harness.owner).await.unwrap(),
        Vec::new()
    );
    error
}

#[tokio::test]
async fn registration_refuses_responses_a_browser_on_another_site_or_a_weak_authenticator_gives() {
    let cases: [(&str, Spoil); 6] = [
        ("origin", |a| a.origin = "https://evil.example".to_owned()),
        ("relying party", |a| a.rp_id = "evil.example".to_owned()),
        ("type", |a| a.kind = Some("webauthn.get")),
        ("frame", |a| a.cross_origin = true),
        ("verification", |a| a.flags = USER_PRESENT),
        ("backup", |a| {
            a.flags = USER_PRESENT | USER_VERIFIED | BACKUP_STATE
        }),
    ];
    for (name, spoil) in cases {
        let error = refused_registration(spoil).await;
        assert!(matches!(error, PasskeyError::Invalid(_)), "{name}: {error}");
    }
}

#[tokio::test]
async fn registration_refuses_a_mismatched_or_malformed_credential() {
    let harness = harness().await;
    let mut authenticator = Authenticator::new(TestKey::es256());

    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let mut response = authenticator.create(&options);
    response.raw_id = Base64Url(vec![1; 16]);
    response.id = Base64UrlUnpadded::encode_string(&response.raw_id.0);
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::Invalid(_))
    ));

    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    response = authenticator.create(&options);
    response.id = "another".to_owned();
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::Invalid(_))
    ));

    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    response = authenticator.create(&options);
    response.response.attestation_object.0.push(0);
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::Invalid(_))
    ));
}

#[tokio::test]
async fn the_same_credential_registers_once() {
    let harness = harness().await;
    let mut authenticator = registered(&harness, TestKey::es256()).await;
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let response = authenticator.create(&options);
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::Exists)
    ));
}

#[tokio::test]
async fn login_refuses_a_wrong_signature_user_handle_or_unknown_credential() {
    let harness = harness().await;
    let authenticator = registered(&harness, TestKey::es256()).await;

    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let mut response = authenticator.get(&options);
    response.response.signature.0 = TestKey::es256().sign(b"something else");
    assert!(matches!(
        harness.passkeys.authenticate(&response, CLIENT, t0()).await,
        Err(PasskeyError::Invalid(_))
    ));

    let options = harness.passkeys.login_options(t0()).await.unwrap();
    response = authenticator.get(&options);
    response.response.user_handle = Some(Base64Url(vec![0; 16]));
    assert!(matches!(
        harness.passkeys.authenticate(&response, CLIENT, t0()).await,
        Err(PasskeyError::Invalid(_))
    ));

    let options = harness.passkeys.login_options(t0()).await.unwrap();
    response = authenticator.get(&options);
    response.response.user_handle = None;
    assert!(matches!(
        harness.passkeys.authenticate(&response, CLIENT, t0()).await,
        Err(PasskeyError::Invalid(_))
    ));

    let stranger = Authenticator::new(TestKey::es256());
    assert!(matches!(
        log_in(&harness, &stranger).await,
        Err(PasskeyError::UnknownCredential)
    ));
}

#[tokio::test]
async fn login_refuses_another_origin_relying_party_or_unverified_user() {
    let cases: [(&str, Spoil); 4] = [
        ("origin", |a| a.origin = "https://evil.example".to_owned()),
        ("relying party", |a| a.rp_id = "evil.example".to_owned()),
        ("type", |a| a.kind = Some("webauthn.create")),
        ("verification", |a| a.flags = USER_PRESENT),
    ];
    for (name, spoil) in cases {
        let harness = harness().await;
        let mut authenticator = registered(&harness, TestKey::es256()).await;
        spoil(&mut authenticator);
        let error = log_in(&harness, &authenticator).await.unwrap_err();
        assert!(matches!(error, PasskeyError::Invalid(_)), "{name}: {error}");
    }
}

#[tokio::test]
async fn a_counter_that_goes_back_is_refused() {
    let harness = harness().await;
    let mut authenticator = Authenticator::new(TestKey::es256());
    authenticator.sign_count = 7;
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let response = authenticator.create(&options);
    harness
        .passkeys
        .register(&harness.owner, &response, CLIENT, t0())
        .await
        .unwrap();

    authenticator.sign_count = 8;
    log_in(&harness, &authenticator).await.unwrap();
    // A clone still at 8 is refused after the original signed with 8.
    assert!(matches!(
        log_in(&harness, &authenticator).await,
        Err(PasskeyError::CounterRegressed)
    ));
}

#[tokio::test]
async fn registration_refuses_an_attestation_other_than_none() {
    let packed = Value::Map(vec![
        (Value::from("alg"), Value::from(key::ES256)),
        (Value::from("sig"), Value::Bytes(vec![0; 64])),
    ]);
    let cases = [
        ("packed format", Value::from("packed"), packed.clone()),
        ("packed statement", Value::from("none"), packed),
        (
            "statement not a map",
            Value::from("none"),
            Value::Array(vec![]),
        ),
        (
            "format not text",
            Value::Bytes(b"none".to_vec()),
            Value::Map(vec![]),
        ),
        (
            "tagged format",
            Value::Tag(0, Box::new(Value::from("none"))),
            Value::Map(vec![]),
        ),
    ];
    for (name, fmt, statement) in cases {
        let harness = harness().await;
        let mut authenticator = Authenticator::new(TestKey::es256());
        let options = harness
            .passkeys
            .registration_options(&harness.owner, t0())
            .await
            .unwrap();
        let response = authenticator.create_with(&options, fmt, statement);
        let error = harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await
            .unwrap_err();
        assert!(matches!(error, PasskeyError::Invalid(_)), "{name}: {error}");
        assert_eq!(
            harness.passkeys.list(&harness.owner).await.unwrap(),
            Vec::new(),
            "{name}"
        );
    }

    // An attestation object without a statement is refused too.
    let harness = harness().await;
    let mut authenticator = Authenticator::new(TestKey::es256());
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let mut response = authenticator.create(&options);
    let members = attestation_object(&response.response.attestation_object.0).unwrap();
    let without: Vec<_> = members
        .into_iter()
        .filter(|(name, _)| name.as_text() != Some("attStmt"))
        .collect();
    response.response.attestation_object = Base64Url(cbor(&Value::Map(without)));
    assert!(matches!(
        harness
            .passkeys
            .register(&harness.owner, &response, CLIENT, t0())
            .await,
        Err(PasskeyError::Invalid(
            "the attestation statement is not empty"
        ))
    ));
}

#[tokio::test]
async fn login_refuses_an_assertion_that_carries_a_credential() {
    let harness = harness().await;
    let authenticator = registered(&harness, TestKey::es256()).await;
    let options = harness.passkeys.login_options(t0()).await.unwrap();
    let response = authenticator.get_with(&options, true);
    assert!(matches!(
        harness.passkeys.authenticate(&response, CLIENT, t0()).await,
        Err(PasskeyError::Invalid(
            "the assertion carries attested credential data"
        ))
    ));
    log_in(&harness, &authenticator).await.unwrap();
}

#[tokio::test]
async fn ceremonies_are_audited_and_a_refused_login_names_no_credential() {
    use AuditAction::{PasskeyLogin, PasskeyLoginFailed, PasskeyRegistered, PasskeyRemoved};
    let harness = harness().await;
    let authenticator = registered(&harness, TestKey::es256()).await;
    log_in(&harness, &authenticator).await.unwrap();
    let stranger = Authenticator::new(TestKey::es256());
    assert!(log_in(&harness, &stranger).await.is_err());
    let id = &authenticator.credential_id;
    let removed = harness.passkeys.remove(&harness.owner, id, CLIENT).await;
    removed.unwrap();

    let every_time = std::time::UNIX_EPOCH..SystemTime::now() + Duration::from_secs(60);
    let events = harness.storage.audit_events_between(every_time).await;
    let seen: Vec<_> = (events.unwrap().into_iter())
        .map(|event| (event.actor, event.action, event.subject, event.client))
        .collect();
    let owner = AuditActor::User(harness.owner.id);
    let passkey = AuditSubject::Passkey(id.clone());
    let tenant = AuditSubject::Tenant(tenant::single_tenant());
    let client = Some(CLIENT);
    assert_eq!(
        seen,
        [
            (owner.clone(), PasskeyRegistered, passkey.clone(), client),
            (owner.clone(), PasskeyLogin, passkey.clone(), client),
            (AuditActor::Client, PasskeyLoginFailed, tenant, client),
            (owner, PasskeyRemoved, passkey, client),
        ]
    );
}

#[tokio::test]
async fn a_removed_passkey_no_longer_logs_in() {
    let harness = harness().await;
    let kept = registered(&harness, TestKey::ed25519()).await;
    let removed = registered(&harness, TestKey::es256()).await;
    log_in(&harness, &removed).await.unwrap();

    let other = harness
        .storage
        .create_user(&Identity::local("other"), None)
        .await
        .unwrap();
    assert!(matches!(
        harness
            .passkeys
            .remove(&other, &removed.credential_id, CLIENT)
            .await,
        Err(PasskeyError::UnknownCredential)
    ));
    harness
        .passkeys
        .remove(&harness.owner, &removed.credential_id, CLIENT)
        .await
        .unwrap();
    assert!(matches!(
        harness
            .passkeys
            .remove(&harness.owner, &removed.credential_id, CLIENT)
            .await,
        Err(PasskeyError::UnknownCredential)
    ));

    assert!(matches!(
        log_in(&harness, &removed).await,
        Err(PasskeyError::UnknownCredential)
    ));
    log_in(&harness, &kept).await.unwrap();
    let left: Vec<_> = harness
        .passkeys
        .list(&harness.owner)
        .await
        .unwrap()
        .into_iter()
        .map(|passkey| passkey.credential_id)
        .collect();
    assert_eq!(left, vec![kept.credential_id]);
}

#[tokio::test]
async fn registration_options_are_issued_while_login_challenges_are_full() {
    let harness = harness().await;
    for _ in 0..MAX_PENDING_LOGIN_CHALLENGES {
        harness.passkeys.login_options(t0()).await.unwrap();
    }
    assert!(matches!(
        harness.passkeys.login_options(t0()).await,
        Err(PasskeyError::Busy)
    ));
    let mut authenticator = Authenticator::new(TestKey::es256());
    let options = harness
        .passkeys
        .registration_options(&harness.owner, t0())
        .await
        .unwrap();
    let response = authenticator.create(&options);
    harness
        .passkeys
        .register(&harness.owner, &response, CLIENT, t0())
        .await
        .unwrap();

    for _ in 0..MAX_PENDING_REGISTRATION_CHALLENGES {
        harness
            .passkeys
            .registration_options(&harness.owner, t0())
            .await
            .unwrap();
    }
    assert!(matches!(
        harness
            .passkeys
            .registration_options(&harness.owner, t0())
            .await,
        Err(PasskeyError::Busy)
    ));
}

#[tokio::test]
async fn authenticator_data_with_extensions_parses_and_trailing_bytes_do_not() {
    let authenticator = Authenticator::new(TestKey::ed25519());
    let mut data = authenticator.authenticator_data(true);
    data[32] |= EXTENSION_DATA;
    data.extend(cbor(&Value::Map(vec![(
        Value::from("credProtect"),
        Value::from(2),
    )])));
    let parsed = AuthenticatorData::parse(&data).unwrap();
    assert_eq!(parsed.attested.unwrap().id, authenticator.credential_id);

    data.push(0);
    assert!(AuthenticatorData::parse(&data).is_err());
    assert!(AuthenticatorData::parse(&data[..36]).is_err());
}

/// `depth` arrays, each holding the next, around a zero.
fn nested(depth: usize) -> Vec<u8> {
    let mut value = Value::from(0);
    for _ in 0..depth {
        value = Value::Array(vec![value]);
    }
    cbor(&value)
}

#[test]
fn malformed_attestation_objects_are_refused() {
    let invalid = |bytes: &[u8]| match attestation_object(bytes) {
        Err(PasskeyError::Invalid(reason)) => reason,
        other => panic!("{bytes:02x?} gave {other:?}"),
    };
    let not_cbor = "the attestation object is not CBOR";
    let cases: [(&[u8], &str); 9] = [
        (&[], not_cbor),
        (&[0x18], not_cbor),
        // A byte string claiming more bytes than follow.
        (&[0xa1, 0x61, b'a', 0x45, 1, 2], not_cbor),
        // A map claiming 2^32 entries in five bytes.
        (&[0xba, 0xff, 0xff, 0xff, 0xff], not_cbor),
        (&[0x1c], not_cbor),
        // A key that is not UTF-8.
        (&[0xa1, 0x62, 0xc3, 0x28, 0x00], not_cbor),
        (&[0x82, 0x00, 0x00], "the attestation object is not a map"),
        (
            &[0xa1, 0x01, 0x00],
            "the attestation object has a key that is not text",
        ),
        (
            &[0xa2, 0x61, b'a', 0x00, 0x61, b'a', 0x00],
            "the attestation object repeats a key",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(invalid(input), expected, "{input:02x?}");
    }

    let mut trailing = cbor(&Value::Map(vec![(Value::from("fmt"), Value::from("none"))]));
    assert!(attestation_object(&trailing).is_ok());
    trailing.push(0);
    assert_eq!(invalid(&trailing), "bytes follow the attestation object");

    let mut deep = vec![0xa1, 0x61, b'a'];
    deep.extend(nested(CBOR_DEPTH));
    assert_eq!(invalid(&deep), not_cbor);
    let mut shallow = vec![0xa1, 0x61, b'a'];
    shallow.extend(nested(CBOR_DEPTH - 2));
    assert!(attestation_object(&shallow).is_ok());
}

#[test]
fn members_of_the_wrong_type_or_tagged_are_not_found_as_such() {
    let members = attestation_object(&cbor(&Value::Map(vec![
        (
            Value::from("fmt"),
            Value::Tag(0, Box::new(Value::from("none"))),
        ),
        (Value::from("authData"), Value::from("not bytes")),
    ])))
    .unwrap();
    assert!(!matches!(member(&members, "fmt"), Some(Value::Text(_))));
    assert_eq!(member(&members, "authData").and_then(Value::as_bytes), None);
    assert_eq!(member(&members, "attStmt"), None);
}

#[test]
fn a_credential_public_key_that_is_truncated_or_too_deep_is_refused() {
    let authenticator = Authenticator::new(TestKey::es256());
    let data = authenticator.authenticator_data(true);
    assert!(AuthenticatorData::parse(&data[..data.len() - 1]).is_err());

    let key_start = data.len() - authenticator.key.cose().len();
    let mut deep = data[..key_start].to_vec();
    deep.extend(nested(CBOR_DEPTH + 1));
    assert_eq!(
        AuthenticatorData::parse(&deep).unwrap_err(),
        "the credential public key is not CBOR"
    );
}
