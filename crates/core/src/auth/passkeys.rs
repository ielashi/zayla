//! Passkeys, through `webauthn-rs`, bound to the address in `ZAYLA_URL`.
//!
//! User files hold passkeys as `@simplewebauthn` stored them for the
//! TypeScript backend: the credential id, the COSE public key, the counter,
//! transports, and whether the key is backed up (`device_type`, `backed_up`).
//! [`credential`] rebuilds `webauthn-rs`'s own credential from exactly that,
//! and a passkey registered here is written back in the same format, so either
//! backend signs in with a passkey the other registered.
//!
//! Sign-in is usernameless (any passkey Zayla knows may answer) and requires
//! user verification: a PIN, a fingerprint or Face ID.

use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use webauthn_rs::prelude::{
    AttestationFormat, COSEKey, Credential, DiscoverableAuthentication, ParsedAttestation,
    PasskeyRegistration, Url, Uuid, Webauthn, WebauthnBuilder,
};
use webauthn_rs_proto::{
    AuthenticatorTransport, RegisteredExtensions, ResidentKeyRequirement, UserVerificationPolicy,
};

pub use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use super::CredentialError;
use super::zayla_url::ZaylaUrl;
use crate::files::user::PasskeyFile;
use crate::js_compat::iso;
use crate::library::{Library, User};

/// How long a browser gives someone to answer their passkey's prompt.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// `@simplewebauthn`'s word for a passkey that can be backed up or synced.
const MULTI_DEVICE: &str = "multiDevice";
const SINGLE_DEVICE: &str = "singleDevice";

/// The passkey ceremonies for one address.
pub struct Passkeys {
    webauthn: Webauthn,
    /// The host they are bound to.
    rp_id: String,
}

/// A registration in flight, to be held until its answer comes back.
pub struct Registration(PasskeyRegistration);

/// A sign-in in flight, to be held until its answer comes back.
pub struct SignIn(DiscoverableAuthentication);

/// A passkey ceremony that failed, in words for the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

fn refused(e: impl std::fmt::Display) -> Refused {
    Refused(e.to_string())
}

impl Passkeys {
    /// Passkeys for Zayla opened at `url`, shown in the passkey prompt as `rp_name`.
    pub fn new(url: &ZaylaUrl, rp_name: &str) -> Result<Passkeys, String> {
        let origin = Url::parse(&url.origin).map_err(|e| e.to_string())?;
        let webauthn = WebauthnBuilder::new(&url.host, &origin)
            .and_then(|b| b.rp_name(rp_name).timeout(TIMEOUT).build())
            .map_err(|e| format!("ZAYLA_URL={} can't have passkeys: {e}", url.origin))?;
        Ok(Passkeys {
            webauthn,
            rp_id: url.host.clone(),
        })
    }

    /// Whether `stored` can sign in at this address. One that doesn't say
    /// which address it was made for is taken to be for this one.
    pub fn can_use(&self, stored: &PasskeyFile) -> bool {
        stored.rp_id.as_ref().is_none_or(|id| *id == self.rp_id) && credential(stored).is_ok()
    }

    /// Begin adding a passkey to `user`: the options for the browser, as
    /// JSON, and what to hold until it answers. It asks for a discoverable
    /// passkey, so it signs in without a username, and excludes the ones the
    /// user has.
    pub fn start_registration(
        &self,
        user: &User,
    ) -> Result<(serde_json::Value, Registration), Refused> {
        let exclude = user
            .file
            .passkeys
            .iter()
            .filter_map(|p| URL_SAFE_NO_PAD.decode(&p.id).ok())
            .collect::<Vec<_>>();
        let (mut options, state) = self
            .webauthn
            .start_passkey_registration(
                Uuid::new_v4(),
                &user.file.username,
                &user.file.username,
                Some(exclude),
            )
            .map_err(refused)?;
        if let Some(selection) = options.public_key.authenticator_selection.as_mut() {
            selection.resident_key = Some(ResidentKeyRequirement::Required);
            selection.require_resident_key = true;
        }
        let json = serde_json::to_value(&options.public_key).map_err(refused)?;
        Ok((json, Registration(state)))
    }

    /// Check the browser's `answer` to a registration, giving the passkey as
    /// a user file stores it, first used never.
    pub fn finish_registration(
        &self,
        answer: &RegisterPublicKeyCredential,
        state: &Registration,
        now: DateTime<Utc>,
    ) -> Result<PasskeyFile, Refused> {
        let passkey = self
            .webauthn
            .finish_passkey_registration(answer, &state.0)
            .map_err(refused)?;
        let credential = Credential::from(passkey);
        let public_key = cose_key_bytes(&answer.response.attestation_object)
            .ok_or_else(|| Refused("the passkey's public key can't be read".into()))?;
        let transports = answer.response.transports.as_ref().map(|ts| {
            ts.iter()
                .filter(|t| **t != AuthenticatorTransport::Unknown)
                .filter_map(|t| serde_json::to_value(t).ok()?.as_str().map(str::to_owned))
                .collect()
        });
        Ok(PasskeyFile {
            id: URL_SAFE_NO_PAD.encode(&credential.cred_id),
            public_key: URL_SAFE_NO_PAD.encode(public_key),
            counter: u64::from(credential.counter),
            transports,
            device_type: Some(
                if credential.backup_eligible {
                    MULTI_DEVICE
                } else {
                    SINGLE_DEVICE
                }
                .into(),
            ),
            backed_up: credential.backup_state,
            rp_id: Some(self.rp_id.clone()),
            created_at: iso(now),
            last_used_at: None,
        })
    }

    /// Begin a sign-in any passkey Zayla knows may answer: the options for the
    /// browser, as JSON, and what to hold until it answers.
    pub fn start_sign_in(&self) -> Result<(serde_json::Value, SignIn), Refused> {
        let (options, state) = self
            .webauthn
            .start_discoverable_authentication()
            .map_err(refused)?;
        let json = serde_json::to_value(&options.public_key).map_err(refused)?;
        Ok((json, SignIn(state)))
    }

    /// Check the browser's `answer` to a sign-in against the passkey it names,
    /// `stored`, giving the counter to record. A passkey that didn't verify its
    /// user, or whose counter is behind the stored one, is refused.
    pub fn finish_sign_in(
        &self,
        answer: &PublicKeyCredential,
        state: SignIn,
        stored: &PasskeyFile,
    ) -> Result<u32, Refused> {
        let credential = credential(stored)?;
        let result = self
            .webauthn
            .finish_discoverable_authentication_v2(answer, state.0, &credential)
            .map_err(refused)?;
        Ok(result.counter())
    }
}

/// `webauthn-rs`'s credential for a passkey as a user file stores it.
///
/// Every stored passkey verified its user when it was registered, which
/// `@simplewebauthn` required; whether it can be backed up is what
/// `@simplewebauthn` calls its device type.
pub fn credential(stored: &PasskeyFile) -> Result<Credential, Refused> {
    let unreadable = |what: &str| Refused(format!("the stored passkey's {what} can't be read"));
    let cred_id = URL_SAFE_NO_PAD
        .decode(&stored.id)
        .map_err(|_| unreadable("id"))?;
    let cose = URL_SAFE_NO_PAD
        .decode(&stored.public_key)
        .map_err(|_| unreadable("public key"))?;
    let value: serde_cbor_2::Value =
        serde_cbor_2::from_slice(&cose).map_err(|_| unreadable("public key"))?;
    let cred = COSEKey::try_from(&value).map_err(|_| unreadable("public key"))?;
    let counter = u32::try_from(stored.counter).map_err(|_| unreadable("counter"))?;
    let transports = stored.transports.as_ref().map(|ts| {
        ts.iter()
            .filter_map(|t| t.parse::<AuthenticatorTransport>().ok())
            .collect()
    });
    Ok(Credential {
        cred_id,
        cred,
        counter,
        transports,
        user_verified: true,
        backup_eligible: stored.device_type.as_deref() == Some(MULTI_DEVICE),
        backup_state: stored.backed_up,
        registration_policy: UserVerificationPolicy::Required,
        extensions: RegisteredExtensions::none(),
        attestation: ParsedAttestation::default(),
        attestation_format: AttestationFormat::None,
    })
}

/// The COSE public key in an attestation object, byte for byte as the
/// authenticator wrote it, which is what `@simplewebauthn` stores.
fn cose_key_bytes(attestation_object: &[u8]) -> Option<Vec<u8>> {
    use serde_cbor_2::Value;
    let Value::Map(object) = serde_cbor_2::from_slice(attestation_object).ok()? else {
        return None;
    };
    let Some(Value::Bytes(auth_data)) = object.get(&Value::Text("authData".into())) else {
        return None;
    };
    // rpIdHash (32), flags (1), counter (4), AAGUID (16), credential id length (2).
    let id_length = usize::from(u16::from_be_bytes([
        *auth_data.get(53)?,
        *auth_data.get(54)?,
    ]));
    let key = auth_data.get(55 + id_length..)?;
    // The key is one CBOR item; extensions may follow it.
    let mut items = serde_cbor_2::Deserializer::from_slice(key).into_iter::<Value>();
    items.next()?.ok()?;
    Some(key[..items.byte_offset()].to_vec())
}

impl Library {
    /// The passkey with this credential id, and whose it is.
    pub fn passkey(&self, id: &str) -> Option<(&User, &PasskeyFile)> {
        self.users()
            .find_map(|u| u.file.passkeys.iter().find(|p| p.id == id).map(|p| (u, p)))
    }

    /// Add a passkey to the user `token` signs in, giving how many they have
    /// now. A credential id already registered, to anyone, is refused.
    pub fn add_passkey(
        &mut self,
        token: &str,
        passkey: PasskeyFile,
        now: DateTime<Utc>,
    ) -> Result<usize, CredentialError> {
        let user = self
            .session_user(token, now)
            .ok_or(CredentialError::SignedOut)?;
        let (user_id, count) = (user.id.clone(), user.file.passkeys.len() + 1);
        if self.passkey(&passkey.id).is_some() {
            return Err(io::Error::other(format!(
                "a passkey with id {} is already registered",
                passkey.id
            ))
            .into());
        }
        self.change_user(&user_id, |file| file.passkeys.push(passkey))?;
        Ok(count)
    }

    /// Remove a passkey of the user `token` signs in, and end their other
    /// sessions, one of which it may have begun. Returns the token of the new
    /// session that takes this one's place. Refused when it would leave
    /// neither a password nor a passkey that works with `passkeys`, the
    /// ceremonies on offer, if any.
    pub fn remove_passkey(
        &mut self,
        token: &str,
        id: &str,
        passkeys: Option<&Passkeys>,
        now: DateTime<Utc>,
    ) -> Result<String, CredentialError> {
        self.change_and_sign_out_others(token, now, |file| {
            let before = file.passkeys.len();
            file.passkeys.retain(|p| p.id != id);
            if file.passkeys.len() == before {
                return Err(CredentialError::NoSuchPasskey);
            }
            let has_way_in = file.password_hash.is_some()
                || passkeys.is_some_and(|on| file.passkeys.iter().any(|p| on.can_use(p)));
            if has_way_in {
                Ok(())
            } else {
                Err(CredentialError::LastWayIn)
            }
        })
    }

    /// Sign in whoever has the passkey with this id, which answered at `now`
    /// with `counter`: a new session's token, or None if the passkey was
    /// removed while its answer was checked.
    pub fn sign_in_with_passkey(
        &mut self,
        id: &str,
        counter: u32,
        passkeys: &Passkeys,
        now: DateTime<Utc>,
    ) -> io::Result<Option<String>> {
        let Some(owner) = self.passkey(id).map(|(u, _)| u.id.clone()) else {
            return Ok(None);
        };
        self.change_user(&owner, |file| {
            if let Some(p) = file.passkeys.iter_mut().find(|p| p.id == id) {
                p.counter = u64::from(counter);
                p.last_used_at = Some(iso(now));
                p.rp_id = Some(passkeys.rp_id.clone());
            }
        })?;
        self.create_session(&owner, now).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A P-256 key as the parity harness's device writes it, COSE-encoded.
    const COSE: &str = "pQECAyYgASFYICHVzrnjRsXFTNcRe0Wp98CpKPD0JVWzNXnYltizOeA3IlggzPkcVWBcs2by1-4Hius65PzR9f13sv_rrKQ2FJc9TZ4";

    fn stored(device_type: &str, backed_up: bool) -> PasskeyFile {
        PasskeyFile {
            id: URL_SAFE_NO_PAD.encode(b"test-passkey"),
            public_key: COSE.into(),
            counter: 3,
            transports: Some(vec!["internal".into(), "hybrid".into()]),
            device_type: Some(device_type.into()),
            backed_up,
            rp_id: None,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            last_used_at: None,
        }
    }

    #[test]
    fn a_stored_passkey_becomes_a_credential_with_its_key_counter_and_backup_state() {
        let single = credential(&stored(SINGLE_DEVICE, false)).unwrap();
        assert_eq!(single.cred_id.as_slice(), b"test-passkey");
        assert_eq!(single.counter, 3);
        assert_eq!(
            single.transports,
            Some(vec![
                AuthenticatorTransport::Internal,
                AuthenticatorTransport::Hybrid
            ])
        );
        assert!(!single.backup_eligible && !single.backup_state);

        let synced = credential(&stored(MULTI_DEVICE, true)).unwrap();
        assert!(synced.backup_eligible && synced.backup_state);
    }

    #[test]
    fn a_stored_passkey_whose_key_cant_be_read_is_refused() {
        let broken = PasskeyFile {
            public_key: "not-cose".into(),
            ..stored(SINGLE_DEVICE, false)
        };
        assert!(credential(&broken).is_err());
    }

    fn passkeys_at(address: &str) -> Passkeys {
        let url = ZaylaUrl::parse(Some(address)).unwrap().unwrap();
        Passkeys::new(&url, "Zayla").unwrap()
    }

    /// A Library whose one user has these passkeys, and a session of theirs.
    fn holding(
        password_hash: Option<&str>,
        passkeys: Vec<PasskeyFile>,
    ) -> (tempfile::TempDir, Library, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path(), None).unwrap();
        let user = library
            .create_user(crate::files::user::UserFile {
                username: "owner".into(),
                password_hash: password_hash.map(str::to_owned),
                passkeys,
                ..Default::default()
            })
            .unwrap();
        let token = library.create_session(&user.id, Utc::now()).unwrap();
        (dir, library, token)
    }

    /// A passkey with this id, which has to be base64url to be usable.
    fn named(id: &str) -> PasskeyFile {
        PasskeyFile {
            id: id.into(),
            ..stored(SINGLE_DEVICE, false)
        }
    }

    #[test]
    fn a_passkey_goes_with_the_other_sessions_and_the_last_way_in_stays() {
        let here = passkeys_at("https://zayla.example.com");
        let now = Utc::now();
        let (_dir, mut library, token) = holding(None, vec![named("keya"), named("keyb")]);
        let other = library
            .sign_in_with_passkey("keya", 4, &here, now)
            .unwrap()
            .unwrap();

        assert!(matches!(
            library.remove_passkey(&token, "keyc", Some(&here), now),
            Err(CredentialError::NoSuchPasskey)
        ));
        assert!(library.session_user(&other, now).is_some());

        let fresh = library
            .remove_passkey(&token, "keya", Some(&here), now)
            .unwrap();
        assert!(library.session_user(&token, now).is_none());
        assert!(library.session_user(&other, now).is_none());
        // One removed while its answer was being checked signs nobody in.
        assert_eq!(
            library.sign_in_with_passkey("keya", 5, &here, now).unwrap(),
            None
        );

        assert!(matches!(
            library.remove_passkey(&fresh, "keyb", Some(&here), now),
            Err(CredentialError::LastWayIn)
        ));
        assert!(library.passkey("keyb").is_some());
        assert!(library.session_user(&fresh, now).is_some());
    }

    #[test]
    fn with_a_password_the_last_passkey_can_go_whether_or_not_passkeys_are_on() {
        let here = passkeys_at("https://zayla.example.com");
        for on in [None, Some(&here)] {
            let (_dir, mut library, token) = holding(Some("a hash"), vec![named("keya")]);
            library
                .remove_passkey(&token, "keya", on, Utc::now())
                .unwrap();
            assert!(library.passkey("keya").is_none());
        }
    }

    #[test]
    fn only_a_passkey_that_works_here_is_a_way_in() {
        let here = passkeys_at("https://zayla.example.com");
        let elsewhere = PasskeyFile {
            rp_id: Some("old.example.com".into()),
            ..named("other")
        };
        let unreadable = PasskeyFile {
            public_key: "not-cose".into(),
            ..named("other")
        };
        for (other, on) in [
            (named("other"), None),
            (elsewhere, Some(&here)),
            (unreadable, Some(&here)),
        ] {
            let (_dir, mut library, token) = holding(None, vec![named("keya"), other]);
            assert!(matches!(
                library.remove_passkey(&token, "keya", on, Utc::now()),
                Err(CredentialError::LastWayIn)
            ));
        }
    }

    #[test]
    fn a_session_that_has_ended_adds_no_passkey() {
        let now = Utc::now();
        let (_dir, mut library, token) = holding(None, vec![]);
        let fresh = library.sign_out_others(&token, now).unwrap();
        assert!(matches!(
            library.add_passkey(&token, named("keya"), now),
            Err(CredentialError::SignedOut)
        ));
        assert_eq!(library.add_passkey(&fresh, named("keya"), now).unwrap(), 1);
        assert!(library.add_passkey(&fresh, named("keya"), now).is_err());
    }
}
