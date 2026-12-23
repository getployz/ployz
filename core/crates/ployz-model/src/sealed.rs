use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::separation;
use crate::value::base64_newtype;
pub use sealer::*;

/// What a value Ployz seals to a Cluster is for. A value sealed for one purpose
/// opens for no other, and for no other Cluster.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum PlatformPurpose {
    /// The Cloudflare tunnel token the Tunnel Connector runs with.
    IngressTunnel,
    /// The Tailscale auth key the Private Access router joins the tailnet with.
    PrivateAccess,
    BackupBucket,
}

impl PlatformPurpose {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IngressTunnel => "ingress-tunnel",
            Self::PrivateAccess => "private-access",
            Self::BackupBucket => "backup-bucket",
        }
    }

    /// HPKE associated data binding a value to this purpose and to the Cluster
    /// whose Sealing Key is `cluster`.
    #[must_use]
    pub fn associated_data(self, cluster: &crate::SealingPublicKey) -> Vec<u8> {
        let mut aad = Vec::new();
        put(&mut aad, separation::PLATFORM_SEALED);
        put(&mut aad, self.as_str().as_bytes());
        put(&mut aad, cluster.as_bytes());
        aad
    }
}

/// A registry login a client sealed to a Cluster's Sealing Key for one registry host.
/// It opens on that Cluster only, and only to pull an image from that host. Cloud
/// carries it and never opens it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SealedLogin {
    /// As [`crate::login_host`] names it, such as `ghcr.io` or `docker.io`.
    pub host: String,
    /// A [`crate::RegistryAuth`] as JSON.
    pub sealed: Ciphertext,
}

impl SealedLogin {
    /// HPKE associated data binding this login to its host and to the Cluster whose
    /// Sealing Key is `cluster`.
    #[must_use]
    pub fn associated_data(&self, cluster: &crate::SealingPublicKey) -> Vec<u8> {
        let mut aad = Vec::new();
        put(&mut aad, separation::REGISTRY_LOGIN);
        put(&mut aad, self.host.as_bytes());
        put(&mut aad, cluster.as_bytes());
        aad
    }
}

/// HPKE X25519 encapsulated key plus the ChaCha20-Poly1305 tag.
const MIN_CIPHERTEXT_LEN: usize = 32 + 16;

/// One container environment value as a Machine receives it.
///
/// Text stays a bare JSON string, so a Machine that predates Sealed values
/// rejects the object forms instead of starting a container without them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum EnvValue {
    Text(String),
    Sealed(SealedValue),
    Template(Template),
}

/// A value assembled from literal text and Sealed parts, such as a URL with a
/// sealed password.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub template: Vec<EnvPart>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum EnvPart {
    Text(String),
    Sealed(SealedValue),
}

/// One variable's value sealed to the Cluster's Sealing Key, bound to the
/// variable it was authored as.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SealedValue {
    pub sealed: Ciphertext,
    pub scope: SealedScope,
    pub key: String,
}

/// Where the sealed variable was authored.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SealedScope {
    Shared,
    Service(#[ts(type = "string")] Uuid),
}

/// A Sealed value the browser sealed to one Environment's Sealing Key, bound to
/// the variable it was authored as. Cloud carries it and never opens it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientSealedValue {
    /// The Environment whose Sealing Key opens it: in any other it is Not set.
    #[ts(type = "string")]
    pub sealed_for: Uuid,
    pub value: SealedValue,
}

/// HPKE encapsulated key followed by the ciphertext.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct Ciphertext(Vec<u8>);

/// The authored Organization, Environment and Service a spec's Sealed values
/// were sealed for. The authored Service is not the runtime Service ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SealedIdentity {
    pub organization: String,
    #[ts(type = "string")]
    pub environment: Uuid,
    #[ts(type = "string")]
    pub service: Uuid,
}

impl EnvValue {
    /// The literal value, when it holds no Sealed part.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Sealed(_) | Self::Template(_) => None,
        }
    }

    /// Every Sealed part, in the order the value joins them.
    #[must_use]
    pub fn sealed_parts(&self) -> Vec<&SealedValue> {
        match self {
            Self::Text(_) => Vec::new(),
            Self::Sealed(value) => vec![value],
            Self::Template(template) => template
                .template
                .iter()
                .filter_map(|part| match part {
                    EnvPart::Text(_) => None,
                    EnvPart::Sealed(value) => Some(value),
                })
                .collect(),
        }
    }

    #[must_use]
    pub fn is_sealed(&self) -> bool {
        !matches!(self, Self::Text(_))
    }
}

impl From<String> for EnvValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for EnvValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl SealedValue {
    /// HPKE associated data binding this value to the variable it was authored
    /// as, in `identity`'s Organization and Environment.
    #[must_use]
    pub fn associated_data(&self, identity: &SealedIdentity) -> Vec<u8> {
        let mut aad = Vec::new();
        put(&mut aad, separation::SEALED_VALUE);
        put(&mut aad, identity.organization.as_bytes());
        put(&mut aad, identity.environment.as_bytes());
        match self.scope {
            SealedScope::Shared => put(&mut aad, b"shared"),
            SealedScope::Service(service) => {
                put(&mut aad, b"service");
                put(&mut aad, service.as_bytes());
            }
        }
        put(&mut aad, self.key.as_bytes());
        aad
    }
}

fn put(aad: &mut Vec<u8>, field: &[u8]) {
    let len = u32::try_from(field.len()).expect("associated data field fits in u32");
    aad.extend_from_slice(&len.to_be_bytes());
    aad.extend_from_slice(field);
}

impl Ciphertext {
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Ciphertext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Ciphertext(..)")
    }
}

base64_newtype!(
    Ciphertext,
    "sealed value",
    "base64 of at least 48 bytes",
    AtLeast(MIN_CIPHERTEXT_LEN)
);

/// The longest `KEY=value` string Linux passes a program, with its closing NUL:
/// `MAX_ARG_STRLEN`. A Container given a longer one never starts.
pub const MAX_ENV_STRING: usize = 128 * 1024;

/// Why `value` can't be sealed as variable `key`, or `None`: what the Store checks
/// of a value it can read, and a Server of one it opens. Ciphertext hides most of it
/// from the Store, so a client checks it before sealing.
#[must_use]
pub fn sealed_value_problem(key: &str, value: &str) -> Option<&'static str> {
    if key == "PORT" {
        Some("PORT can't be sealed: Ployz reads it to route traffic.")
    } else if value.is_empty() {
        Some("A secret can't be empty. Set it as a plain value instead.")
    } else if value.contains('\0') {
        Some("A value can't hold a null character.")
    } else if value.contains("${{") {
        Some("A secret can't contain ${{. Set it as a plain value instead.")
    } else if crate::scrub::has_short_row(value) {
        Some(
            "Each line of a secret needs at least 6 characters, so logs can hide it. Put JSON on one line, or encode the value as base64.",
        )
    } else if key.len() + value.len() + 2 > MAX_ENV_STRING {
        Some("Too long: a variable holds at most 128 KiB, name included.")
    } else {
        None
    }
}

/// Seals a value to a Cluster's Sealing Key the way a Machine opens it: HPKE base
/// mode over X25519, HKDF-SHA256 and ChaCha20-Poly1305, bound by
/// [`SealedValue::associated_data`] to the variable, Service, Environment and
/// Organization it was authored as. The CLI, the Store and the dashboard (through
/// WASM) seal with this; ployzd opens.
mod sealer {
    use thiserror::Error;
    #[cfg(any(test, feature = "test-keypair"))]
    use zeroize::Zeroizing;

    use super::{
        Ciphertext, PlatformPurpose, SealedIdentity, SealedLogin, SealedScope, SealedValue,
    };
    #[cfg(any(test, feature = "test-keypair"))]
    use crate::hpke_suite::OpenAs;
    use crate::hpke_suite::{self, SealAs};
    use crate::separation;
    use crate::{ClientSealedValue, SealingPublicKey};

    /// HPKE refused to seal: the recipient's key is of low order.
    #[derive(Debug, Error)]
    #[error("sealing failed")]
    pub struct SealError;

    /// Seals `plaintext` as the variable `key` of `identity`'s Service, to `recipient`.
    ///
    /// # Errors
    /// [`SealError`] when HPKE refuses `recipient`.
    pub fn seal_value(
        recipient: &SealingPublicKey,
        identity: &SealedIdentity,
        key: &str,
        plaintext: &str,
    ) -> Result<ClientSealedValue, SealError> {
        let mut value = SealedValue {
            sealed: Ciphertext::from_bytes(Vec::new()),
            scope: SealedScope::Service(identity.service),
            key: key.to_owned(),
        };
        let aad = value.associated_data(identity);
        let sealed = hpke_suite::seal(
            SealAs::Base,
            recipient.as_bytes(),
            separation::SEALED_VALUE,
            &aad,
            plaintext.as_bytes(),
        )
        .map_err(|_| SealError)?;
        value.sealed = Ciphertext::from_bytes(sealed);
        Ok(ClientSealedValue {
            sealed_for: identity.environment,
            value,
        })
    }

    /// Seals `plaintext` for `purpose` to the Cluster whose Sealing Key is `cluster`.
    ///
    /// # Errors
    /// [`SealError`] when HPKE refuses `cluster`.
    pub fn seal_platform(
        cluster: &SealingPublicKey,
        purpose: PlatformPurpose,
        plaintext: &[u8],
    ) -> Result<Ciphertext, SealError> {
        hpke_suite::seal(
            SealAs::Base,
            cluster.as_bytes(),
            separation::PLATFORM_SEALED,
            &purpose.associated_data(cluster),
            plaintext,
        )
        .map(Ciphertext::from_bytes)
        .map_err(|_| SealError)
    }

    /// Seals `login` to the Cluster whose Sealing Key is `cluster`, for pulls from `host`.
    ///
    /// # Errors
    /// [`SealError`] when HPKE refuses `cluster`.
    pub fn seal_login(
        cluster: &SealingPublicKey,
        host: &str,
        login: &crate::RegistryAuth,
    ) -> Result<SealedLogin, SealError> {
        let mut sealed = SealedLogin {
            host: host.to_owned(),
            sealed: Ciphertext::from_bytes(Vec::new()),
        };
        let plaintext = zeroize::Zeroizing::new(serde_json::to_vec(login).map_err(|_| SealError)?);
        let bytes = hpke_suite::seal(
            SealAs::Base,
            cluster.as_bytes(),
            separation::REGISTRY_LOGIN,
            &sealed.associated_data(cluster),
            &plaintext,
        )
        .map_err(|_| SealError)?;
        sealed.sealed = Ciphertext::from_bytes(bytes);
        Ok(sealed)
    }

    /// A throwaway Sealing Key for tests that open what [`seal_value`] sealed, as a
    /// Machine does. Never a real Cluster's key.
    #[cfg(any(test, feature = "test-keypair"))]
    pub struct Keypair {
        private: Zeroizing<[u8; 32]>,
        public: SealingPublicKey,
    }

    #[cfg(any(test, feature = "test-keypair"))]
    impl Keypair {
        #[must_use]
        pub fn generate() -> Self {
            let private = hpke_suite::generate_private();
            let public = SealingPublicKey::from_bytes(hpke_suite::public_key(&private));
            Self { private, public }
        }

        #[must_use]
        pub fn public(&self) -> SealingPublicKey {
            self.public
        }

        /// The plaintext of `sealed` as `identity` authored it, or `None` when it was
        /// sealed to another key or another identity.
        #[must_use]
        pub fn open(
            &self,
            identity: &SealedIdentity,
            sealed: &ClientSealedValue,
        ) -> Option<String> {
            let aad = sealed.value.associated_data(identity);
            let plaintext = hpke_suite::open(
                OpenAs::Base,
                &self.private,
                separation::SEALED_VALUE,
                &aad,
                sealed.value.sealed.as_bytes(),
            )
            .ok()?;
            String::from_utf8(plaintext.to_vec()).ok()
        }

        /// The login `sealed` holds, as a Server opens it, or `None` when it was sealed
        /// to another key or for another host.
        #[must_use]
        pub fn open_login(&self, sealed: &SealedLogin) -> Option<crate::RegistryAuth> {
            let plaintext = hpke_suite::open(
                OpenAs::Base,
                &self.private,
                separation::REGISTRY_LOGIN,
                &sealed.associated_data(&self.public),
                sealed.sealed.as_bytes(),
            )
            .ok()?;
            serde_json::from_slice(&plaintext).ok()
        }

        /// The bytes of `sealed` as sealed for `purpose` to this key, or `None` when
        /// it was sealed to another key or for another purpose.
        #[must_use]
        pub fn open_platform(
            &self,
            purpose: PlatformPurpose,
            sealed: &Ciphertext,
        ) -> Option<Vec<u8>> {
            self.open_platform_for(&self.public, purpose, sealed)
        }

        /// The bytes of `sealed` as sealed for `purpose` to the Cluster whose identity is
        /// `cluster`, under this key as its recipient key, or `None` when it doesn't open.
        #[must_use]
        pub fn open_platform_for(
            &self,
            cluster: &SealingPublicKey,
            purpose: PlatformPurpose,
            sealed: &Ciphertext,
        ) -> Option<Vec<u8>> {
            hpke_suite::open(
                OpenAs::Base,
                &self.private,
                separation::PLATFORM_SEALED,
                &purpose.associated_data(cluster),
                sealed.as_bytes(),
            )
            .ok()
            .map(|opened| opened.to_vec())
        }
    }

    #[cfg(test)]
    mod tests {
        use uuid::Uuid;

        use super::{Keypair, PlatformPurpose, seal_platform, seal_value};
        use crate::{SealedIdentity, SealedScope, SealedValue};

        fn authored() -> SealedIdentity {
            SealedIdentity {
                organization: "org_1".into(),
                environment: Uuid::from_u128(2),
                service: Uuid::from_u128(3),
            }
        }

        #[test]
        fn a_sealed_value_opens_only_as_it_was_authored() {
            let keypair = Keypair::generate();
            let identity = authored();
            let sealed = seal_value(&keypair.public(), &identity, "TOKEN", "hunter2").unwrap();

            assert_eq!(sealed.sealed_for, identity.environment);
            assert_eq!(sealed.value.key, "TOKEN");
            assert_eq!(sealed.value.scope, SealedScope::Service(identity.service));
            assert_eq!(keypair.open(&identity, &sealed).as_deref(), Some("hunter2"));

            let other_organization = SealedIdentity {
                organization: "org_2".into(),
                ..identity
            };
            assert_eq!(keypair.open(&other_organization, &sealed), None);
            let other_environment = SealedIdentity {
                environment: Uuid::from_u128(4),
                ..identity
            };
            assert_eq!(keypair.open(&other_environment, &sealed), None);
            assert_eq!(Keypair::generate().open(&authored(), &sealed), None);
            let encoded = serde_json::to_string(&sealed).unwrap();
            assert!(!encoded.contains("hunter2"));
        }

        #[test]
        fn a_value_moved_to_another_variable_or_service_does_not_open() {
            let keypair = Keypair::generate();
            let sealed = seal_value(&keypair.public(), &authored(), "TOKEN", "hunter2").unwrap();

            let mut renamed = sealed.clone();
            renamed.value.key = "OTHER".into();
            assert_eq!(keypair.open(&authored(), &renamed), None);

            let mut moved = sealed;
            moved.value.scope = SealedScope::Service(Uuid::from_u128(4));
            assert_eq!(keypair.open(&authored(), &moved), None);
        }

        #[test]
        fn a_private_access_key_opens_for_its_purpose_only() {
            let cluster = Keypair::generate();
            let sealed = seal_platform(
                &cluster.public(),
                PlatformPurpose::PrivateAccess,
                b"tskey-auth-k",
            )
            .unwrap();
            assert_eq!(
                cluster
                    .open_platform(PlatformPurpose::PrivateAccess, &sealed)
                    .as_deref(),
                Some(&b"tskey-auth-k"[..])
            );
            assert_eq!(
                cluster.open_platform(PlatformPurpose::IngressTunnel, &sealed),
                None,
                "a tunnel token's purpose does not open it"
            );
        }

        #[test]
        fn a_platform_value_opens_for_its_purpose_on_its_cluster_only() {
            let cluster = Keypair::generate();
            let sealed = seal_platform(
                &cluster.public(),
                PlatformPurpose::IngressTunnel,
                b"eyJhIjoxfQ",
            )
            .unwrap();
            assert_eq!(
                cluster
                    .open_platform(PlatformPurpose::IngressTunnel, &sealed)
                    .as_deref(),
                Some(&b"eyJhIjoxfQ"[..])
            );
            assert_eq!(
                Keypair::generate().open_platform(PlatformPurpose::IngressTunnel, &sealed),
                None,
                "another Cluster's key does not open it"
            );
            let as_env = SealedValue {
                sealed: sealed.clone(),
                scope: SealedScope::Shared,
                key: "TUNNEL_TOKEN".into(),
            };
            assert_eq!(
                cluster.open(
                    &authored(),
                    &crate::ClientSealedValue {
                        sealed_for: authored().environment,
                        value: as_env,
                    }
                ),
                None,
                "a platform value is not an env value"
            );
            assert!(!String::from(sealed).contains("eyJhIjoxfQ"));
        }
    }
}

/// Registry credentials for pulling one private image. Debug never prints them.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RegistryAuth {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub username: Option<String>,
    /// The password or access token.
    pub password: String,
}

impl fmt::Debug for RegistryAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RegistryAuth { .. }")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use base64::{Engine as _, engine::general_purpose::STANDARD};

    use super::*;

    fn identity() -> SealedIdentity {
        SealedIdentity {
            organization: "org_1".into(),
            environment: Uuid::from_u128(1),
            service: Uuid::from_u128(2),
        }
    }

    fn sealed(key: &str) -> SealedValue {
        SealedValue {
            sealed: Ciphertext::from_bytes(vec![7; MIN_CIPHERTEXT_LEN]),
            scope: SealedScope::Service(Uuid::from_u128(2)),
            key: key.into(),
        }
    }

    #[test]
    fn text_stays_a_bare_string_on_the_wire() {
        let env = BTreeMap::from([("A".to_owned(), EnvValue::from("b"))]);
        assert_eq!(serde_json::to_string(&env).unwrap(), r#"{"A":"b"}"#);
    }

    #[test]
    fn sealed_and_template_values_round_trip() {
        let env = BTreeMap::from([
            ("TOKEN".to_owned(), EnvValue::Sealed(sealed("TOKEN"))),
            (
                "URL".to_owned(),
                EnvValue::Template(Template {
                    template: vec![
                        EnvPart::Text("postgres://app:".into()),
                        EnvPart::Sealed(sealed("DB_PASSWORD")),
                        EnvPart::Text("@db".into()),
                    ],
                }),
            ),
        ]);
        let json = serde_json::to_string(&env).unwrap();
        let back: BTreeMap<String, EnvValue> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, env);
        let keys: Vec<_> = back
            .get("URL")
            .unwrap()
            .sealed_parts()
            .into_iter()
            .map(|part| &part.key)
            .collect();
        assert_eq!(keys, ["DB_PASSWORD"]);
    }

    #[test]
    fn a_string_map_reader_rejects_a_sealed_value() {
        let env = BTreeMap::from([("TOKEN".to_owned(), EnvValue::Sealed(sealed("TOKEN")))]);
        let json = serde_json::to_string(&env).unwrap();
        assert!(serde_json::from_str::<BTreeMap<String, String>>(&json).is_err());
    }

    #[test]
    fn short_or_unknown_sealed_shapes_are_refused() {
        let short = serde_json::json!({ "sealed": STANDARD.encode([1; 47]), "scope": "shared", "key": "A" });
        assert!(serde_json::from_value::<EnvValue>(short).is_err());
        let mut extra = serde_json::to_value(sealed("A")).unwrap();
        extra
            .as_object_mut()
            .unwrap()
            .insert("algorithm".into(), "x".into());
        assert!(serde_json::from_value::<EnvValue>(extra).is_err());
    }

    #[test]
    fn associated_data_separates_every_bound_field() {
        let value = sealed("TOKEN");
        let base = value.associated_data(&identity());
        let other_env = SealedIdentity {
            environment: Uuid::from_u128(3),
            ..identity()
        };
        let other_org = SealedIdentity {
            organization: "org_2".into(),
            ..identity()
        };
        let shared = SealedValue {
            scope: SealedScope::Shared,
            ..sealed("TOKEN")
        };
        for other in [
            value.associated_data(&other_env),
            value.associated_data(&other_org),
            sealed("TOKEM").associated_data(&identity()),
            shared.associated_data(&identity()),
        ] {
            assert_ne!(other, base);
        }
    }
}
