//! Passkeys for local users under ADR 0050, implemented from the W3C Web
//! Authentication Level 3 recommendation.
//!
//! [`Passkeys`] runs the two ceremonies. A ceremony is two requests. The first
//! returns options holding a fresh challenge, which storage keeps as a digest
//! until [`CHALLENGE_LIFETIME`] has passed. The second presents the browser's
//! answer, whose client data names that challenge, and the challenge is
//! deleted before anything else is checked, so each one answers once.
//!
//! Every ceremony requires user verification, and a login asks for a
//! discoverable credential, so the owner logs in without typing a username.
//! Attestation is not requested, and an attestation statement that arrives is
//! not checked, which the recommendation allows for a relying party that does
//! not restrict which authenticators register.
//!
//! A registration, a removal, a login and a refused login each append an
//! audit event under ADR 0038 with the client address the caller resolved.
//! A refused login names neither a user nor the credential id it presented.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use base64ct::{Base64UrlUnpadded, Encoding as _};
use ciborium::Value;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::storage::{
    AuditAction, AuditActor, AuditSubject, ChallengePurpose, Passkey, PasskeyChallenge, Storage,
    StorageError, TokenHash, User, stored_time,
};
use crate::tenant;

pub mod key;

/// The WebAuthn relying party the coordinator checks passkeys against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    /// The relying party id, a domain that every origin is or ends in.
    pub id: String,
    /// Each origin in its serialized form, such as `https://c.example:8470`,
    /// which is how the browser writes it into the client data.
    pub origins: Vec<String>,
}

/// How long the browser may take over a ceremony, and how long its
/// challenge stays valid. The recommendation suggests 300 to 600 seconds
/// when user verification is required.
pub const CHALLENGE_LIFETIME: Duration = Duration::from_secs(300);

/// Login challenges pending at once. A request for login options beyond
/// this is refused, which bounds the table that unauthenticated requests
/// write to.
pub const MAX_PENDING_LOGIN_CHALLENGES: u64 = 1024;

/// Registration challenges pending at once. They count apart from login
/// challenges, so a flood of login options leaves room for the owner, who
/// asks for registration options only after the password.
pub const MAX_PENDING_REGISTRATION_CHALLENGES: u64 = 32;

/// The longest credential id the recommendation allows.
pub const MAX_CREDENTIAL_ID_BYTES: usize = 1023;

/// The deepest nesting of arrays, maps and tags read from an authenticator.
/// A credential public key nests one level and its extension outputs a few
/// more.
const CBOR_DEPTH: usize = 16;

/// Random bytes in a challenge. The recommendation asks for at least 16.
const CHALLENGE_BYTES: usize = 32;

/// The relying party name the authenticator shows.
const RELYING_PARTY_NAME: &str = "Angelia";

// Flags in the authenticator data.
const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
const BACKUP_ELIGIBLE: u8 = 0x08;
const BACKUP_STATE: u8 = 0x10;
const ATTESTED_CREDENTIAL_DATA: u8 = 0x40;
const EXTENSION_DATA: u8 = 0x80;

/// Bytes as unpadded base64url, the encoding of every binary member in the
/// JSON forms of WebAuthn options and responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base64Url(pub Vec<u8>);

impl Serialize for Base64Url {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&Base64UrlUnpadded::encode_string(&self.0))
    }
}

impl<'de> Deserialize<'de> for Base64Url {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Base64UrlUnpadded::decode_vec(&text)
            .map(Self)
            .map_err(|_| serde::de::Error::custom("expected unpadded base64url"))
    }
}

/// `PublicKeyCredentialCreationOptionsJSON`, which the browser turns into
/// the argument of `navigator.credentials.create`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreationOptions {
    pub rp: RelyingPartyEntity,
    pub user: UserEntity,
    pub challenge: Base64Url,
    pub pub_key_cred_params: Vec<CredentialParameters>,
    pub timeout: u64,
    pub exclude_credentials: Vec<CredentialDescriptor>,
    pub authenticator_selection: AuthenticatorSelection,
    pub attestation: &'static str,
}

#[derive(Debug, Serialize)]
pub struct RelyingPartyEntity {
    pub id: String,
    pub name: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEntity {
    /// The user handle, which is the user id's 16 bytes and names no person.
    pub id: Base64Url,
    pub name: String,
    pub display_name: String,
}

#[derive(Debug, Serialize)]
pub struct CredentialParameters {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub alg: i64,
}

#[derive(Debug, Serialize)]
pub struct CredentialDescriptor {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: Base64Url,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatorSelection {
    pub resident_key: &'static str,
    pub require_resident_key: bool,
    pub user_verification: &'static str,
}

/// `PublicKeyCredentialRequestOptionsJSON`, the argument of
/// `navigator.credentials.get`. It names no credential, so the
/// authenticator offers the discoverable ones it holds for the relying party.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOptions {
    pub challenge: Base64Url,
    pub timeout: u64,
    pub rp_id: String,
    pub allow_credentials: Vec<CredentialDescriptor>,
    pub user_verification: &'static str,
}

/// `RegistrationResponseJSON`, from `PublicKeyCredential.toJSON()` after a
/// registration. Members the coordinator does not read are ignored.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistrationResponse {
    pub id: String,
    pub raw_id: Base64Url,
    #[serde(rename = "type")]
    pub kind: String,
    pub response: AttestationResponse,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttestationResponse {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: Base64Url,
    pub attestation_object: Base64Url,
}

/// `AuthenticationResponseJSON`, from `PublicKeyCredential.toJSON()` after a login.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationResponse {
    pub id: String,
    pub raw_id: Base64Url,
    #[serde(rename = "type")]
    pub kind: String,
    pub response: AssertionResponse,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssertionResponse {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: Base64Url,
    pub authenticator_data: Base64Url,
    pub signature: Base64Url,
    #[serde(default)]
    pub user_handle: Option<Base64Url>,
}

/// Why a ceremony was refused. None of them carries a challenge or a key.
#[derive(Debug, thiserror::Error)]
pub enum PasskeyError {
    #[error("too many passkey ceremonies are pending. Retry shortly")]
    Busy,
    #[error("the challenge is unknown, used or expired. Start again")]
    UnknownChallenge,
    #[error("the challenge was issued for another ceremony or another user")]
    WrongCeremony,
    #[error("no passkey with this credential id is registered")]
    UnknownCredential,
    #[error("the authenticator's signature counter did not advance, so it may be a clone")]
    CounterRegressed,
    #[error("this passkey is registered already")]
    Exists,
    #[error("the passkey response is invalid: {0}")]
    Invalid(&'static str),
    #[error("cannot read the system random number generator: {0}")]
    Random(getrandom::Error),
    #[error(transparent)]
    Storage(StorageError),
}

impl From<StorageError> for PasskeyError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::PasskeyExists => Self::Exists,
            other => Self::Storage(other),
        }
    }
}

/// The passkey ceremonies for one relying party over a storage backend.
pub struct Passkeys {
    storage: Arc<dyn Storage>,
    relying_party: RelyingParty,
    rp_id_hash: [u8; 32],
}

impl Passkeys {
    pub fn new(storage: Arc<dyn Storage>, relying_party: RelyingParty) -> Self {
        let rp_id_hash = Sha256::digest(relying_party.id.as_bytes()).into();
        Self {
            storage,
            relying_party,
            rp_id_hash,
        }
    }

    pub fn relying_party(&self) -> &RelyingParty {
        &self.relying_party
    }

    /// The passkeys of `user`, oldest first.
    pub async fn list(&self, user: &User) -> Result<Vec<Passkey>, PasskeyError> {
        Ok(self.storage.passkeys(user.id).await?)
    }

    /// Deletes the passkey with `credential_id` from `user`, who the caller
    /// has authenticated from `client`. Fails with
    /// [`PasskeyError::UnknownCredential`] when the user holds no such passkey.
    pub async fn remove(
        &self,
        user: &User,
        credential_id: &[u8],
        client: IpAddr,
    ) -> Result<(), PasskeyError> {
        if !self.storage.remove_passkey(user.id, credential_id).await? {
            return Err(PasskeyError::UnknownCredential);
        }
        let subject = AuditSubject::Passkey(credential_id.to_vec());
        self.audit(user, AuditAction::PasskeyRemoved, &subject, client)
            .await
    }

    /// Appends an event that `user` caused from `client`.
    async fn audit(
        &self,
        user: &User,
        action: AuditAction,
        subject: &AuditSubject,
        client: IpAddr,
    ) -> Result<(), PasskeyError> {
        self.storage
            .append_client_audit_event(&AuditActor::User(user.id), action, subject, client)
            .await?;
        Ok(())
    }

    /// Options for adding a passkey to `user`, which the caller has
    /// authenticated. The user's passkeys are excluded, so one
    /// authenticator does not register twice.
    pub async fn registration_options(
        &self,
        user: &User,
        now: SystemTime,
    ) -> Result<CreationOptions, PasskeyError> {
        let challenge = self
            .issue(ChallengePurpose::Registration(user.id), now)
            .await?;
        let exclude_credentials = self
            .storage
            .passkeys(user.id)
            .await?
            .into_iter()
            .map(|passkey| descriptor(passkey.credential_id))
            .collect();
        Ok(CreationOptions {
            rp: RelyingPartyEntity {
                id: self.relying_party.id.clone(),
                name: RELYING_PARTY_NAME,
            },
            user: UserEntity {
                id: Base64Url(user.id.as_uuid().as_bytes().to_vec()),
                name: user.identity.subject.clone(),
                display_name: user
                    .display_name
                    .clone()
                    .unwrap_or_else(|| user.identity.subject.clone()),
            },
            challenge,
            pub_key_cred_params: key::ALGORITHMS
                .iter()
                .map(|alg| CredentialParameters {
                    kind: "public-key",
                    alg: *alg,
                })
                .collect(),
            timeout: timeout_millis(),
            exclude_credentials,
            authenticator_selection: AuthenticatorSelection {
                resident_key: "required",
                require_resident_key: true,
                user_verification: "required",
            },
            attestation: "none",
        })
    }

    /// Checks a registration response for `user` from `client` and stores
    /// the passkey.
    pub async fn register(
        &self,
        user: &User,
        response: &RegistrationResponse,
        client: IpAddr,
        now: SystemTime,
    ) -> Result<Passkey, PasskeyError> {
        let client_data =
            self.client_data(&response.response.client_data_json.0, "webauthn.create")?;
        let challenge = self.take(&client_data.challenge, now).await?;
        if challenge.purpose != ChallengePurpose::Registration(user.id) {
            return Err(PasskeyError::WrongCeremony);
        }
        check_credential(&response.kind, &response.id, &response.raw_id)?;

        let attestation = attestation_object(&response.response.attestation_object.0)?;
        // Registration asks for no attestation, and the browser then
        // reports format `none` with an empty statement. Anything else
        // carries a statement the coordinator would not check.
        if member(&attestation, "fmt").and_then(Value::as_text) != Some("none") {
            return Err(PasskeyError::Invalid("the attestation format is not none"));
        }
        if !matches!(member(&attestation, "attStmt"), Some(Value::Map(statement)) if statement.is_empty())
        {
            return Err(PasskeyError::Invalid(
                "the attestation statement is not empty",
            ));
        }
        let auth_data = member(&attestation, "authData")
            .and_then(Value::as_bytes)
            .ok_or(PasskeyError::Invalid(
                "the attestation object has no authenticator data",
            ))?;
        let data = self.authenticator_data(auth_data)?;
        let credential = data.attested.ok_or(PasskeyError::Invalid(
            "the authenticator data holds no credential",
        ))?;
        if credential.id != response.raw_id.0.as_slice() {
            return Err(PasskeyError::Invalid(
                "the credential id differs from the one in the authenticator data",
            ));
        }
        key::PublicKey::from_cose(credential.public_key)
            .map_err(|_| PasskeyError::Invalid("the credential public key is not usable"))?;

        let passkey = Passkey {
            credential_id: credential.id.to_vec(),
            user: user.id,
            public_key: credential.public_key.to_vec(),
            sign_count: data.sign_count,
            created_at: stored_time(now),
            last_used_at: None,
        };
        self.storage.add_passkey(&passkey).await?;
        let subject = AuditSubject::Passkey(passkey.credential_id.clone());
        self.audit(user, AuditAction::PasskeyRegistered, &subject, client)
            .await?;
        Ok(passkey)
    }

    /// Options for logging in with any passkey of this relying party.
    pub async fn login_options(&self, now: SystemTime) -> Result<RequestOptions, PasskeyError> {
        let challenge = self.issue(ChallengePurpose::Authentication, now).await?;
        Ok(RequestOptions {
            challenge,
            timeout: timeout_millis(),
            rp_id: self.relying_party.id.clone(),
            allow_credentials: Vec::new(),
            user_verification: "required",
        })
    }

    /// Checks a login response from `client` and returns the user whose
    /// passkey signed it. The caller takes the login limits of ADR 0043
    /// first, so they bound the events of refused logins.
    pub async fn authenticate(
        &self,
        response: &AuthenticationResponse,
        client: IpAddr,
        now: SystemTime,
    ) -> Result<User, PasskeyError> {
        let user = match self.check_assertion(response, now).await {
            Ok(user) => user,
            Err(PasskeyError::Storage(error)) => return Err(PasskeyError::Storage(error)),
            Err(refused) => {
                let tenant = AuditSubject::Tenant(tenant::single_tenant());
                self.storage
                    .append_client_audit_event(
                        &AuditActor::Client,
                        AuditAction::PasskeyLoginFailed,
                        &tenant,
                        client,
                    )
                    .await?;
                return Err(refused);
            }
        };
        let subject = AuditSubject::Passkey(response.raw_id.0.clone());
        self.audit(&user, AuditAction::PasskeyLogin, &subject, client)
            .await?;
        Ok(user)
    }

    /// The checks of [`authenticate`](Self::authenticate), without the audit.
    async fn check_assertion(
        &self,
        response: &AuthenticationResponse,
        now: SystemTime,
    ) -> Result<User, PasskeyError> {
        let client_data_json = &response.response.client_data_json.0;
        let client_data = self.client_data(client_data_json, "webauthn.get")?;
        let challenge = self.take(&client_data.challenge, now).await?;
        if challenge.purpose != ChallengePurpose::Authentication {
            return Err(PasskeyError::WrongCeremony);
        }
        check_credential(&response.kind, &response.id, &response.raw_id)?;

        let (user, passkey) = self
            .storage
            .passkey(&response.raw_id.0)
            .await?
            .ok_or(PasskeyError::UnknownCredential)?;
        // A discoverable credential returns the user handle it was created
        // with, which has to name the passkey's own user.
        match &response.response.user_handle {
            Some(handle) if handle.0 == user.id.as_uuid().as_bytes() => {}
            Some(_) => return Err(PasskeyError::Invalid("the user handle names another user")),
            None => return Err(PasskeyError::Invalid("the response carries no user handle")),
        }

        let auth_data = &response.response.authenticator_data.0;
        let data = self.authenticator_data(auth_data)?;
        // Only a registration carries a credential in its authenticator data.
        if data.flags & ATTESTED_CREDENTIAL_DATA != 0 {
            return Err(PasskeyError::Invalid(
                "the assertion carries attested credential data",
            ));
        }
        let key = key::PublicKey::from_cose(&passkey.public_key)
            .map_err(|_| PasskeyError::Invalid("the stored public key is not usable"))?;
        let mut signed = Vec::with_capacity(auth_data.len() + 32);
        signed.extend_from_slice(auth_data);
        signed.extend_from_slice(&Sha256::digest(client_data_json));
        if !key.verify(&signed, &response.response.signature.0) {
            return Err(PasskeyError::Invalid("the signature does not verify"));
        }

        if !self
            .storage
            .use_passkey(&passkey.credential_id, data.sign_count, stored_time(now))
            .await?
        {
            return Err(PasskeyError::CounterRegressed);
        }
        Ok(user)
    }

    async fn issue(
        &self,
        purpose: ChallengePurpose,
        now: SystemTime,
    ) -> Result<Base64Url, PasskeyError> {
        let mut bytes = [0u8; CHALLENGE_BYTES];
        getrandom::fill(&mut bytes).map_err(PasskeyError::Random)?;
        let now = stored_time(now);
        let challenge = PasskeyChallenge {
            hash: TokenHash::of(&Base64UrlUnpadded::encode_string(&bytes)),
            purpose,
            created_at: now,
            expires_at: now + CHALLENGE_LIFETIME,
        };
        if !self
            .storage
            .put_passkey_challenge(&challenge, pending_limit(purpose))
            .await?
        {
            return Err(PasskeyError::Busy);
        }
        Ok(Base64Url(bytes.to_vec()))
    }

    async fn take(
        &self,
        challenge: &str,
        now: SystemTime,
    ) -> Result<PasskeyChallenge, PasskeyError> {
        self.storage
            .take_passkey_challenge(&TokenHash::of(challenge), now)
            .await?
            .ok_or(PasskeyError::UnknownChallenge)
    }

    /// Checks the client data the browser wrote, and returns its challenge
    /// text for the caller to look up.
    fn client_data(&self, bytes: &[u8], kind: &str) -> Result<ClientData, PasskeyError> {
        let data: ClientData = serde_json::from_slice(bytes)
            .map_err(|_| PasskeyError::Invalid("the client data is not the expected JSON"))?;
        if data.kind != kind {
            return Err(PasskeyError::Invalid(
                "the client data is for another ceremony",
            ));
        }
        if !self.relying_party.origins.contains(&data.origin) {
            return Err(PasskeyError::Invalid(
                "the origin is not one the coordinator serves",
            ));
        }
        // A page framed by another site cannot run a ceremony.
        if data.cross_origin == Some(true) || data.top_origin.is_some() {
            return Err(PasskeyError::Invalid(
                "the ceremony ran inside a frame from another origin",
            ));
        }
        Ok(data)
    }

    fn authenticator_data<'a>(
        &self,
        bytes: &'a [u8],
    ) -> Result<AuthenticatorData<'a>, PasskeyError> {
        let data = AuthenticatorData::parse(bytes).map_err(PasskeyError::Invalid)?;
        if data.rp_id_hash != self.rp_id_hash {
            return Err(PasskeyError::Invalid(
                "the credential belongs to another relying party",
            ));
        }
        if data.flags & USER_PRESENT == 0 {
            return Err(PasskeyError::Invalid(
                "the authenticator reports no user presence",
            ));
        }
        if data.flags & USER_VERIFIED == 0 {
            return Err(PasskeyError::Invalid(
                "the authenticator did not verify the user",
            ));
        }
        if data.flags & BACKUP_STATE != 0 && data.flags & BACKUP_ELIGIBLE == 0 {
            return Err(PasskeyError::Invalid(
                "the authenticator reports a backup it cannot make",
            ));
        }
        Ok(data)
    }
}

fn pending_limit(purpose: ChallengePurpose) -> u64 {
    match purpose {
        ChallengePurpose::Registration(_) => MAX_PENDING_REGISTRATION_CHALLENGES,
        ChallengePurpose::Authentication => MAX_PENDING_LOGIN_CHALLENGES,
    }
}

fn timeout_millis() -> u64 {
    u64::try_from(CHALLENGE_LIFETIME.as_millis()).unwrap_or(u64::MAX)
}

fn descriptor(id: Vec<u8>) -> CredentialDescriptor {
    CredentialDescriptor {
        kind: "public-key",
        id: Base64Url(id),
    }
}

/// Checks the members that repeat the credential id.
fn check_credential(kind: &str, id: &str, raw_id: &Base64Url) -> Result<(), PasskeyError> {
    if kind != "public-key" {
        return Err(PasskeyError::Invalid(
            "the credential is not a public key credential",
        ));
    }
    if raw_id.0.is_empty() || raw_id.0.len() > MAX_CREDENTIAL_ID_BYTES {
        return Err(PasskeyError::Invalid(
            "the credential id has an invalid length",
        ));
    }
    if id != Base64UrlUnpadded::encode_string(&raw_id.0) {
        return Err(PasskeyError::Invalid("`id` and `rawId` differ"));
    }
    Ok(())
}

/// The members of `CollectedClientData` the coordinator checks.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    #[serde(default)]
    cross_origin: Option<bool>,
    #[serde(default)]
    top_origin: Option<String>,
}

/// The authenticator data of section 6.1 of the recommendation.
#[derive(Debug)]
struct AuthenticatorData<'a> {
    rp_id_hash: [u8; 32],
    flags: u8,
    sign_count: u32,
    attested: Option<AttestedCredential<'a>>,
}

#[derive(Debug)]
struct AttestedCredential<'a> {
    id: &'a [u8],
    /// The COSE key, exactly as many bytes as its CBOR item takes.
    public_key: &'a [u8],
}

impl<'a> AuthenticatorData<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, &'static str> {
        const TRUNCATED: &str = "the authenticator data is truncated";
        if bytes.len() < 37 {
            return Err(TRUNCATED);
        }
        let mut rp_id_hash = [0u8; 32];
        rp_id_hash.copy_from_slice(&bytes[..32]);
        let flags = bytes[32];
        let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);
        let mut rest = &bytes[37..];

        let attested = if flags & ATTESTED_CREDENTIAL_DATA != 0 {
            // A 16-byte AAGUID, then a two-byte length and the credential id.
            if rest.len() < 18 {
                return Err(TRUNCATED);
            }
            let length = usize::from(u16::from_be_bytes([rest[16], rest[17]]));
            rest = &rest[18..];
            if length == 0 || length > MAX_CREDENTIAL_ID_BYTES {
                return Err("the credential id has an invalid length");
            }
            if rest.len() < length {
                return Err(TRUNCATED);
            }
            let (id, after) = rest.split_at(length);
            let (_, after_key) =
                cbor_prefix(after).map_err(|_| "the credential public key is not CBOR")?;
            let public_key = &after[..after.len() - after_key.len()];
            rest = after_key;
            Some(AttestedCredential { id, public_key })
        } else {
            None
        };
        if flags & EXTENSION_DATA != 0 {
            let (extensions, after) =
                cbor_prefix(rest).map_err(|_| "the extension outputs are not CBOR")?;
            if !matches!(extensions, Value::Map(_)) {
                return Err("the extension outputs are not a map");
            }
            rest = after;
        }
        if !rest.is_empty() {
            return Err("bytes follow the authenticator data");
        }
        Ok(Self {
            rp_id_hash,
            flags,
            sign_count,
            attested,
        })
    }
}

/// Decodes the CBOR item that starts `bytes`, returning it with the bytes
/// that follow it.
fn cbor_prefix(bytes: &[u8]) -> Result<(Value, &[u8]), ciborium::de::Error<std::io::Error>> {
    let mut rest = bytes;
    let value = ciborium::de::from_reader_with_recursion_limit(&mut rest, CBOR_DEPTH)?;
    Ok((value, rest))
}

/// The members of an attestation object, a map keyed by text that has to
/// fill `bytes` exactly. `ciborium` keeps a repeated key, so a map that
/// names one twice is refused here.
fn attestation_object(bytes: &[u8]) -> Result<Vec<(Value, Value)>, PasskeyError> {
    const NOT_CBOR: PasskeyError = PasskeyError::Invalid("the attestation object is not CBOR");
    let (value, rest) = cbor_prefix(bytes).map_err(|_| NOT_CBOR)?;
    let Value::Map(members) = value else {
        return Err(PasskeyError::Invalid("the attestation object is not a map"));
    };
    if !rest.is_empty() {
        return Err(PasskeyError::Invalid("bytes follow the attestation object"));
    }
    for (index, (name, _)) in members.iter().enumerate() {
        if !name.is_text() {
            return Err(PasskeyError::Invalid(
                "the attestation object has a key that is not text",
            ));
        }
        if members[..index].iter().any(|(earlier, _)| earlier == name) {
            return Err(PasskeyError::Invalid(
                "the attestation object repeats a key",
            ));
        }
    }
    Ok(members)
}

/// The value under the text key `name` in a map's members.
fn member<'a>(members: &'a [(Value, Value)], name: &str) -> Option<&'a Value> {
    members
        .iter()
        .find(|(key, _)| key.as_text() == Some(name))
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests;
