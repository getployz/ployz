use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::fmt;
use ts_rs::TS;
use uuid::Uuid;

use crate::VolumeOrigin;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

impl Tier {
    pub const ALL: [Self; 4] = [Self::Hourly, Self::Daily, Self::Weekly, Self::Monthly];

    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Hourly => "hourly/",
            Self::Daily => "daily/",
            Self::Weekly => "weekly/",
            Self::Monthly => "monthly/",
        }
    }

    #[must_use]
    pub const fn full(self) -> bool {
        matches!(self, Self::Weekly | Self::Monthly)
    }

    #[must_use]
    pub const fn least_base(self) -> Option<Self> {
        match self {
            Self::Hourly => Some(Self::Daily),
            Self::Daily => Some(Self::Weekly),
            Self::Weekly | Self::Monthly => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub volume: VolumeOrigin,
    pub upload: u64,
    pub tier: Tier,
    pub snapped: u64,
    pub attempt: Uuid,
    pub guid: u64,
    pub base: Option<Base>,
    pub record: RecordDigest,
    /// The Volume's size limit when it was backed up, which a restore of it takes.
    pub bound: u64,
    pub chunks: Vec<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    pub upload: u64,
    pub manifest: ManifestDigest,
    pub guid: u64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ManifestDigest([u8; 32]);

impl ManifestDigest {
    #[must_use]
    pub fn of(sealed: &[u8]) -> Self {
        Self(sha2::Sha256::digest(sealed).into())
    }
}

impl TryFrom<String> for ManifestDigest {
    type Error = crate::ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        crate::hex::decode(&value).map(Self).ok_or_else(|| {
            crate::ValueError::new("manifest digest", &value, "64 lowercase hex digits")
        })
    }
}

impl std::fmt::Display for ManifestDigest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::hex::write(&self.0, formatter)
    }
}

impl From<ManifestDigest> for String {
    fn from(digest: ManifestDigest) -> Self {
        crate::hex::encode(&digest.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub volume: VolumeOrigin,
    pub next: u64,
    pub listed: Vec<CatalogEntry>,
    pub pending: Vec<PendingUpload>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogEntry {
    pub upload: u64,
    pub attempt: Uuid,
    pub manifest: ManifestDigest,
    pub tier: Tier,
    pub snapped: u64,
    pub guid: u64,
    pub base: Option<u64>,
    pub bound: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingUpload {
    pub upload: u64,
    pub started: u64,
    pub attempt: Uuid,
}

pub trait Maced: Serialize + serde::de::DeserializeOwned {
    const KIND: &'static [u8];
    fn volume(&self) -> &VolumeOrigin;
}

impl Maced for Manifest {
    const KIND: &'static [u8] = crate::separation::BACKUP_MANIFEST;
    fn volume(&self) -> &VolumeOrigin {
        &self.volume
    }
}

impl Maced for Catalog {
    const KIND: &'static [u8] = crate::separation::BACKUP_CATALOG;
    fn volume(&self) -> &VolumeOrigin {
        &self.volume
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BucketCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl std::fmt::Debug for BucketCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BucketCredentials")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BucketKeyCopy {
    pub line: KeyCopyLine,
    pub public_key: crate::SealingPublicKey,
    pub backup: crate::SealingKeyBackup,
    pub generation: u64,
}

/// The release line that wrote a bucket's copy of the Sealing Key. A copy from Ployz 0.4 or earlier has no
/// `line`, so 0.5 and later never seed a recovery from it, and 0.4 and earlier refuse a copy that has one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum KeyCopyLine {
    #[serde(rename = "v1")]
    V1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChunkAt {
    pub volume: VolumeOrigin,
    pub upload: u64,
    pub attempt: Uuid,
    pub index: u64,
}

#[derive(Debug, Eq, thiserror::Error, PartialEq)]
pub enum OpenFailed {
    #[error("the backup object is malformed")]
    Malformed,
    #[error("the backup object was not written with this Cluster's keys, or was changed")]
    Forged,
    #[error("the backup object belongs to another Volume")]
    Misplaced,
    #[error("the manifest is not the base its diff was written against")]
    NotTheBase,
}

#[cfg(not(target_arch = "wasm32"))]
pub use keys::BackupKeys;

#[cfg(not(target_arch = "wasm32"))]
mod keys {
    use chacha20poly1305::{
        KeyInit as _, XChaCha20Poly1305, XNonce,
        aead::{Aead as _, Payload},
    };
    use hkdf::{
        Hkdf,
        hmac::{Hmac, Mac as _},
    };
    use rand_core::{OsRng, RngCore as _, TryRngCore as _};
    use sha2_0_10::Sha256;
    use zeroize::Zeroizing;

    use super::{ChunkAt, Maced, Manifest, ManifestDigest, OpenFailed};
    use crate::separation;

    const CHUNK_VERSION: u8 = 1;
    const NONCE_LEN: usize = 24;
    const MAC_HEX_LEN: usize = 64;

    pub struct BackupKeys {
        chunk: Zeroizing<[u8; 32]>,
        mac: Zeroizing<[u8; 32]>,
        record: Zeroizing<[u8; 32]>,
    }

    impl std::fmt::Debug for BackupKeys {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("BackupKeys(..)")
        }
    }

    impl BackupKeys {
        #[must_use]
        pub fn derive(sealing_secret: &[u8; 32]) -> Self {
            let expand = |label: &[u8]| {
                let mut key = Zeroizing::new([0; 32]);
                Hkdf::<Sha256>::new(None, sealing_secret)
                    .expand(label, key.as_mut_slice())
                    .expect("32 bytes is a valid HKDF-SHA256 output length");
                key
            };
            Self {
                chunk: expand(separation::BACKUP_CHUNK_KEY),
                mac: expand(separation::BACKUP_MAC_KEY),
                record: expand(separation::BACKUP_RECORD_KEY),
            }
        }

        #[must_use]
        pub fn seal_chunk(&self, at: ChunkAt, plaintext: &[u8]) -> Vec<u8> {
            let mut nonce = [0; NONCE_LEN];
            OsRng.unwrap_err().fill_bytes(&mut nonce);
            self.seal_chunk_with(at, nonce, plaintext)
        }

        fn seal_chunk_with(
            &self,
            at: ChunkAt,
            nonce: [u8; NONCE_LEN],
            plaintext: &[u8],
        ) -> Vec<u8> {
            let sealed = self
                .cipher()
                .encrypt(
                    &XNonce::from(nonce),
                    Payload {
                        msg: plaintext,
                        aad: &chunk_aad(at),
                    },
                )
                .expect("XChaCha20-Poly1305 seals any chunk that fits in memory");
            let mut chunk = Vec::with_capacity(1 + NONCE_LEN + sealed.len());
            chunk.push(CHUNK_VERSION);
            chunk.extend_from_slice(&nonce);
            chunk.extend(sealed);
            chunk
        }

        /// # Errors
        /// [`OpenFailed::Malformed`] for a chunk this version can't read, and
        /// [`OpenFailed::Forged`] for one sealed under other keys, at another place, or
        /// changed since.
        pub fn open_chunk(&self, at: ChunkAt, chunk: &[u8]) -> Result<Vec<u8>, OpenFailed> {
            let Some((&CHUNK_VERSION, rest)) = chunk.split_first() else {
                return Err(OpenFailed::Malformed);
            };
            let (nonce, sealed) = rest
                .split_at_checked(NONCE_LEN)
                .ok_or(OpenFailed::Malformed)?;
            let nonce = <[u8; NONCE_LEN]>::try_from(nonce).map_err(|_| OpenFailed::Malformed)?;
            self.cipher()
                .decrypt(
                    &XNonce::from(nonce),
                    Payload {
                        msg: sealed,
                        aad: &chunk_aad(at),
                    },
                )
                .map_err(|_| OpenFailed::Forged)
        }

        /// # Errors
        /// The serializer's error, which a manifest or catalog never meets.
        pub fn seal<T: Maced>(&self, value: &T) -> Result<Vec<u8>, serde_json::Error> {
            let body = serde_json::to_vec(value)?;
            let mut sealed = crate::hex::encode(&self.tag::<T>(&body)).into_bytes();
            sealed.push(b'\n');
            sealed.extend(body);
            Ok(sealed)
        }

        /// # Errors
        /// [`OpenFailed::Malformed`] for bytes that aren't a sealed object of this kind,
        /// [`OpenFailed::Forged`] for one whose MAC doesn't hold under these keys, and
        /// [`OpenFailed::Misplaced`] for one naming another Volume than `volume`.
        pub fn open<T: Maced>(
            &self,
            volume: &crate::VolumeOrigin,
            sealed: &[u8],
        ) -> Result<T, OpenFailed> {
            let (tag, body) = sealed
                .split_at_checked(MAC_HEX_LEN)
                .and_then(|(tag, rest)| Some((tag, rest.strip_prefix(b"\n")?)))
                .ok_or(OpenFailed::Malformed)?;
            let tag = std::str::from_utf8(tag)
                .ok()
                .and_then(crate::hex::decode::<32>)
                .ok_or(OpenFailed::Malformed)?;
            self.mac::<T>(body)
                .verify_slice(&tag)
                .map_err(|_| OpenFailed::Forged)?;
            let value: T = serde_json::from_slice(body).map_err(|_| OpenFailed::Malformed)?;
            if value.volume() != volume {
                return Err(OpenFailed::Misplaced);
            }
            Ok(value)
        }

        /// # Errors
        /// As [`Self::open`], and [`OpenFailed::NotTheBase`] when `sealed` isn't the exact
        /// manifest `diff` names as its base.
        pub fn open_base(&self, diff: &Manifest, sealed: &[u8]) -> Result<Manifest, OpenFailed> {
            let Some(base) = diff
                .base
                .filter(|base| base.manifest == ManifestDigest::of(sealed))
            else {
                return Err(OpenFailed::NotTheBase);
            };
            let parent: Manifest = self.open(&diff.volume, sealed)?;
            if parent.guid != base.guid {
                return Err(OpenFailed::NotTheBase);
            }
            Ok(parent)
        }

        #[must_use]
        pub fn seal_record(&self, record: &[u8]) -> Vec<u8> {
            let tag: [u8; 32] = self.record_mac(record).finalize().into_bytes().into();
            let mut sealed = crate::hex::encode(&tag).into_bytes();
            sealed.push(b'\n');
            sealed.extend_from_slice(record);
            sealed
        }

        /// # Errors
        /// [`OpenFailed::Malformed`] for bytes that aren't a sealed record, and
        /// [`OpenFailed::Forged`] for one these keys didn't seal.
        pub fn open_record<'a>(&self, sealed: &'a [u8]) -> Result<&'a [u8], OpenFailed> {
            let (tag, record) = sealed
                .split_at_checked(MAC_HEX_LEN)
                .and_then(|(tag, rest)| Some((tag, rest.strip_prefix(b"\n")?)))
                .ok_or(OpenFailed::Malformed)?;
            let tag = std::str::from_utf8(tag)
                .ok()
                .and_then(crate::hex::decode::<32>)
                .ok_or(OpenFailed::Malformed)?;
            self.record_mac(record)
                .verify_slice(&tag)
                .map_err(|_| OpenFailed::Forged)?;
            Ok(record)
        }

        fn record_mac(&self, record: &[u8]) -> Hmac<Sha256> {
            let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(self.record.as_slice())
                .expect("HMAC takes a key of any length");
            mac.update(separation::BACKUP_RECORD);
            mac.update(record);
            mac
        }

        fn cipher(&self) -> XChaCha20Poly1305 {
            XChaCha20Poly1305::new_from_slice(self.chunk.as_slice())
                .expect("HKDF gives XChaCha20-Poly1305 its 32-byte key")
        }

        fn mac<T: Maced>(&self, body: &[u8]) -> Hmac<Sha256> {
            let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(self.mac.as_slice())
                .expect("HMAC takes a key of any length");
            mac.update(T::KIND);
            mac.update(body);
            mac
        }

        fn tag<T: Maced>(&self, body: &[u8]) -> [u8; 32] {
            self.mac::<T>(body).finalize().into_bytes().into()
        }
    }

    fn chunk_aad(at: ChunkAt) -> Vec<u8> {
        let mut aad = separation::BACKUP_CHUNK.to_vec();
        aad.extend_from_slice(at.volume.as_bytes());
        aad.extend_from_slice(&at.upload.to_be_bytes());
        aad.extend_from_slice(at.attempt.as_bytes());
        aad.extend_from_slice(&at.index.to_be_bytes());
        aad
    }

    #[cfg(test)]
    mod tests {
        use uuid::Uuid;

        use super::*;
        use crate::backup::RecordDigest;
        use crate::backup::{Base, Catalog, CatalogEntry, PendingUpload, Tier};

        fn origin(byte: u8) -> crate::VolumeOrigin {
            crate::VolumeOrigin::from_bytes([byte; 32])
        }

        fn keys() -> BackupKeys {
            BackupKeys::derive(&[7; 32])
        }

        fn at(index: u64) -> ChunkAt {
            ChunkAt {
                volume: origin(1),
                upload: 3,
                attempt: Uuid::from_u128(5),
                index,
            }
        }

        fn manifest() -> Manifest {
            Manifest {
                volume: origin(1),
                upload: 3,
                tier: Tier::Hourly,
                snapped: 1_765_000_000,
                attempt: Uuid::from_u128(5),
                guid: 11,
                base: Some(Base {
                    upload: 2,
                    manifest: ManifestDigest::of(b"base"),
                    guid: 10,
                }),
                record: RecordDigest::of_body("{}"),
                bound: 1 << 30,
                chunks: vec![64, 17],
            }
        }

        #[test]
        fn a_chunk_opens_only_under_its_keys_at_its_place_in_its_attempt() {
            let sealed = keys().seal_chunk(at(0), b"volume bytes");
            assert_eq!(
                keys().open_chunk(at(0), &sealed),
                Ok(b"volume bytes".to_vec())
            );
            for (opener, place) in [
                (keys(), at(1)),
                (keys(), ChunkAt { upload: 4, ..at(0) }),
                (
                    keys(),
                    ChunkAt {
                        volume: origin(2),
                        ..at(0)
                    },
                ),
                (
                    keys(),
                    ChunkAt {
                        attempt: Uuid::from_u128(6),
                        ..at(0)
                    },
                ),
                (BackupKeys::derive(&[8; 32]), at(0)),
            ] {
                assert_eq!(opener.open_chunk(place, &sealed), Err(OpenFailed::Forged));
            }
            let mut changed = sealed.clone();
            if let Some(last) = changed.last_mut() {
                *last ^= 1;
            }
            assert_eq!(keys().open_chunk(at(0), &changed), Err(OpenFailed::Forged));
            assert_eq!(
                keys().open_chunk(at(0), sealed.get(..20).unwrap_or_default()),
                Err(OpenFailed::Malformed)
            );
        }

        #[test]
        fn a_manifest_or_catalog_opens_only_as_itself_under_its_keys_for_its_volume() {
            let sealed = keys().seal(&manifest()).unwrap();
            let volume = origin(1);
            assert_eq!(keys().open::<Manifest>(&volume, &sealed), Ok(manifest()));
            assert_eq!(
                keys().open::<Catalog>(&volume, &sealed),
                Err(OpenFailed::Forged)
            );
            assert_eq!(
                BackupKeys::derive(&[8; 32]).open::<Manifest>(&volume, &sealed),
                Err(OpenFailed::Forged)
            );
            assert_eq!(
                keys().open::<Manifest>(&origin(2), &sealed),
                Err(OpenFailed::Misplaced)
            );
            let edited = String::from_utf8(sealed)
                .unwrap()
                .replace("\"upload\":3", "\"upload\":4")
                .into_bytes();
            assert_eq!(
                keys().open::<Manifest>(&volume, &edited),
                Err(OpenFailed::Forged)
            );
        }

        #[test]
        fn a_diff_opens_only_the_exact_base_manifest_it_names() {
            let full = |attempt| Manifest {
                upload: 2,
                tier: Tier::Weekly,
                attempt: Uuid::from_u128(attempt),
                guid: 10,
                base: None,
                ..manifest()
            };
            let named = keys().seal(&full(7)).unwrap();
            let other = keys().seal(&full(8)).unwrap();
            let diff = Manifest {
                base: Some(Base {
                    upload: 2,
                    manifest: ManifestDigest::of(&named),
                    guid: 10,
                }),
                ..manifest()
            };
            assert_eq!(keys().open_base(&diff, &named), Ok(full(7)));
            assert_eq!(keys().open_base(&diff, &other), Err(OpenFailed::NotTheBase));
            assert_eq!(
                keys().open_base(&full(7), &named),
                Err(OpenFailed::NotTheBase)
            );
        }

        #[test]
        fn backup_formats_stay_readable() {
            let chunk = keys().seal_chunk_with(at(0), [5; NONCE_LEN], b"volume bytes");
            assert_eq!(
                crate::hex::encode(&chunk),
                "01050505050505050505050505050505050505050505050505959d00c72c64bced4badfc7e94342a85a11c605361722b047d995652"
            );
            assert_eq!(
                keys().open_chunk(at(0), &chunk),
                Ok(b"volume bytes".to_vec())
            );
            let sealed = keys().seal(&manifest()).unwrap();
            assert_eq!(
                String::from_utf8(sealed.clone()).unwrap(),
                "47ffb6ec45c4fd41a19ee2f130017c0b493883f4e2471371b6ee8005525a7bc4\n{\"volume\":\"0101010101010101010101010101010101010101010101010101010101010101\",\"upload\":3,\"tier\":\"hourly\",\"snapped\":1765000000,\"attempt\":\"00000000-0000-0000-0000-000000000005\",\"guid\":11,\"base\":{\"upload\":2,\"manifest\":\"cae662172fd450bb0cd710a769079c05bfc5d8e35efa6576edc7d0377afdd4a2\",\"guid\":10},\"record\":\"44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a\",\"bound\":1073741824,\"chunks\":[64,17]}"
            );
            assert_eq!(keys().open::<Manifest>(&origin(1), &sealed), Ok(manifest()));
            let catalog = Catalog {
                volume: origin(1),
                next: 5,
                listed: vec![CatalogEntry {
                    upload: 3,
                    attempt: Uuid::from_u128(5),
                    manifest: ManifestDigest::of(b"manifest"),
                    tier: Tier::Hourly,
                    snapped: 1_765_000_000,
                    guid: 11,
                    base: Some(2),
                    bound: 1 << 30,
                }],
                pending: vec![PendingUpload {
                    upload: 4,
                    started: 1_765_003_600,
                    attempt: Uuid::from_u128(6),
                }],
            };
            let sealed = keys().seal(&catalog).unwrap();
            assert_eq!(
                String::from_utf8(sealed.clone()).unwrap(),
                "a9acb2c2af541ca29f0083cc674fe5d466389ef5c28cfebf97d682d6a61f5545\n{\"volume\":\"0101010101010101010101010101010101010101010101010101010101010101\",\"next\":5,\"listed\":[{\"upload\":3,\"attempt\":\"00000000-0000-0000-0000-000000000005\",\"manifest\":\"05b3abf2579a5eb66403cd78be557fd860633a1fe2103c7642030defe32c657f\",\"tier\":\"hourly\",\"snapped\":1765000000,\"guid\":11,\"base\":2,\"bound\":1073741824}],\"pending\":[{\"upload\":4,\"started\":1765003600,\"attempt\":\"00000000-0000-0000-0000-000000000006\"}]}"
            );
            assert_eq!(keys().open::<Catalog>(&origin(1), &sealed), Ok(catalog));
            let record = keys().seal_record(b"{}");
            assert_eq!(
                String::from_utf8(record.clone()).unwrap(),
                "8ebf869abc5b58ab47667b3bb0dabf0a6d8f7ecec16376722728f670c45e70ad\n{}"
            );
            assert_eq!(keys().open_record(&record), Ok(&b"{}"[..]));
        }

        /// Ployz 0.4 and earlier sealed these with the same Sealing secret as `keys()`.
        #[test]
        fn nothing_ployz_0x_sealed_opens() {
            let chunk = crate::hex::decode::<53>(
                "01050505050505050505050505050505050505050505050505de95ee099b20defd02b99dab1a49f83cacbbddc30115becd13b269f3",
            )
            .unwrap();
            assert_eq!(keys().open_chunk(at(0), &chunk), Err(OpenFailed::Forged));
            let body = String::from_utf8(serde_json::to_vec(&manifest()).unwrap()).unwrap();
            let manifest =
                format!("b5c6b708663908cead8ebb77ca9cbfa14ea2fc45cc810d589bdef5883dc3eef3\n{body}");
            assert_eq!(
                keys().open::<Manifest>(&origin(1), manifest.as_bytes()),
                Err(OpenFailed::Forged)
            );
            let record = "958082716e08eebb0575807ad8d7119b104d0dee69bdc489bd1201be574dc78e\n{}";
            assert_eq!(
                keys().open_record(record.as_bytes()),
                Err(OpenFailed::Forged)
            );
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct RecordDigest([u8; 32]);

impl RecordDigest {
    #[must_use]
    pub fn of_body(body: &str) -> Self {
        Self(sha2::Sha256::digest(body.as_bytes()).into())
    }

    pub fn parse(value: &str) -> Result<Self, crate::ValueError> {
        crate::hex::decode(value).map(Self).ok_or_else(|| {
            crate::ValueError::new("bucket record digest", value, "64 lowercase hex digits")
        })
    }
}

impl fmt::Display for RecordDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::hex::write(&self.0, formatter)
    }
}

impl From<RecordDigest> for String {
    fn from(digest: RecordDigest) -> Self {
        digest.to_string()
    }
}

impl fmt::Debug for RecordDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "RecordDigest({self})")
    }
}

impl TryFrom<String> for RecordDigest {
    type Error = crate::ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}
