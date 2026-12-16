use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use zeroize::Zeroizing;

/// How a generated variable's value is made.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum Generator {
    Characters(Characters),
    Keypair(Keypair),
    Uuid(Uuid),
}

/// `length` characters drawn uniformly from `charset`, written as `secret` takes it,
/// such as `a-zA-Z0-9`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "StoredCharacters"
)]
pub struct Characters {
    length: u16,
    charset: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredCharacters {
    length: u16,
    charset: String,
}

impl TryFrom<StoredCharacters> for Characters {
    type Error = GeneratorError;

    fn try_from(stored: StoredCharacters) -> Result<Self, Self::Error> {
        Self::new(stored.length, &stored.charset)
    }
}

/// A private key, sealed, whose public half is the plain variable `public` of the
/// same Service. Both halves are written in `encoding`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    try_from = "StoredKeypair"
)]
pub struct Keypair {
    keypair: KeyAlgorithm,
    public: String,
    encoding: KeyEncoding,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredKeypair {
    keypair: KeyAlgorithm,
    public: String,
    encoding: KeyEncoding,
}

impl TryFrom<StoredKeypair> for Keypair {
    type Error = GeneratorError;

    fn try_from(stored: StoredKeypair) -> Result<Self, Self::Error> {
        Self::new(stored.keypair, &stored.public, stored.encoding)
    }
}

/// A random version 4 UUID, lowercase and hyphenated.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Uuid {
    uuid: UuidVersion,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum UuidVersion {
    #[default]
    V4,
}

impl Uuid {
    /// The UUID made from 16 random `bytes`.
    #[must_use]
    pub fn made_from(self, bytes: [u8; 16]) -> String {
        let UuidVersion::V4 = self.uuid;
        uuid::Builder::from_random_bytes(bytes)
            .into_uuid()
            .hyphenated()
            .to_string()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum KeyAlgorithm {
    Ed25519,
}

/// How both halves of a [`Keypair`] are written: the 32-byte private seed and the
/// 32-byte public key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum KeyEncoding {
    /// URL-safe base64 without padding, as Sentry Relay reads its credentials.
    #[default]
    Base64url,
    Base64,
    Hex,
}

/// Why text that calls `secret`, `keypair` or `uuid` is not a generated value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GeneratorError {
    #[error(
        "`${{{{ secret(…) }}}}`, `${{{{ keypair(…) }}}}` and `${{{{ uuid() }}}}` must be the whole value"
    )]
    NotWhole,
    #[error("secret takes a length, then a quoted charset: secret(32, \"a-zA-Z0-9\")")]
    Malformed,
    #[error("secret's length is {MIN_LENGTH} to {MAX_LENGTH}")]
    Length,
    #[error(
        "secret's charset is printable ASCII and ranges such as a-z, with at least two different characters and no spaces, quotes or backslashes, even inside a range"
    )]
    Charset,
    #[error(
        "keypair takes quoted arguments: the algorithm, the variable for the public key, and optionally an encoding: keypair(\"ed25519\", \"PUBLIC_KEY\", \"base64url\")"
    )]
    KeypairMalformed,
    #[error("keypair's algorithm is \"ed25519\"")]
    KeypairAlgorithm,
    #[error(
        "keypair's public key variable is letters, digits and _, not starting with a digit, at most 128 characters"
    )]
    KeypairPublic,
    #[error("keypair's encoding is \"base64url\", \"base64\" or \"hex\"")]
    KeypairEncoding,
    #[error("uuid takes no arguments: uuid()")]
    UuidMalformed,
}

/// The fingerprint an [arriving](super::VariableValue::Arriving) generated variable is
/// stored with: never a real one, which is versioned.
pub(super) const AWAITING_FINGERPRINT: &str = "generating";

pub const DEFAULT_LENGTH: u16 = 32;
pub const DEFAULT_CHARSET: &str = "a-zA-Z0-9";
pub const MIN_LENGTH: u16 = 8;
pub const MAX_LENGTH: u16 = 256;

impl Generator {
    /// The generator `text` asks for: `None` when it calls none of `secret`,
    /// `keypair` and `uuid`, so it is ordinary text. `$${{ secret() }}` is the literal text, as
    /// for references.
    ///
    /// # Errors
    /// [`GeneratorError`] when `text` calls one beside other text, or with arguments
    /// it can't take.
    pub fn parse(text: &str) -> Result<Option<Self>, GeneratorError> {
        let Some((function, call)) = whole_call(text) else {
            return if calls_generator(text) {
                Err(GeneratorError::NotWhole)
            } else {
                Ok(None)
            };
        };
        match function {
            Function::Secret => Characters::parse_args(call.trim()).map(Self::Characters),
            Function::Keypair => Keypair::parse_args(call.trim()).map(Self::Keypair),
            Function::Uuid if call.trim().is_empty() => Ok(Self::Uuid(Uuid::default())),
            Function::Uuid => Err(GeneratorError::UuidMalformed),
        }
        .map(Some)
    }

    /// # Errors
    /// [`GeneratorError::Length`] or [`GeneratorError::Charset`] for one `secret`
    /// refuses.
    pub fn new(length: u16, charset: &str) -> Result<Self, GeneratorError> {
        Characters::new(length, charset).map(Self::Characters)
    }
}

impl Characters {
    fn parse_args(args: &str) -> Result<Self, GeneratorError> {
        if args.is_empty() {
            return Self::new(DEFAULT_LENGTH, DEFAULT_CHARSET);
        }
        let (length, charset) = match args.split_once(',') {
            Some((length, charset)) => (length.trim(), Some(quoted(charset.trim())?)),
            None => (args, None),
        };
        if length.is_empty() || !length.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(GeneratorError::Malformed);
        }
        let length = length.parse().map_err(|_| GeneratorError::Length)?;
        Self::new(length, charset.unwrap_or(DEFAULT_CHARSET))
    }

    /// # Errors
    /// [`GeneratorError::Length`] or [`GeneratorError::Charset`] for one `secret`
    /// refuses.
    pub fn new(length: u16, charset: &str) -> Result<Self, GeneratorError> {
        if !(MIN_LENGTH..=MAX_LENGTH).contains(&length) {
            return Err(GeneratorError::Length);
        }
        expand(charset)?;
        Ok(Self {
            length,
            charset: charset.to_owned(),
        })
    }

    #[must_use]
    pub const fn length(&self) -> u16 {
        self.length
    }

    /// The distinct characters the value is drawn from, in ASCII order.
    #[must_use]
    pub fn alphabet(&self) -> Vec<u8> {
        expand(&self.charset).unwrap_or_default()
    }
}

impl Keypair {
    fn parse_args(args: &str) -> Result<Self, GeneratorError> {
        let args = args
            .split(',')
            .map(|arg| {
                arg.trim()
                    .strip_prefix('"')
                    .and_then(|rest| rest.strip_suffix('"'))
                    .ok_or(GeneratorError::KeypairMalformed)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (algorithm, public, encoding) = match args.as_slice() {
            [algorithm, public] => (*algorithm, *public, None),
            [algorithm, public, encoding] => (*algorithm, *public, Some(*encoding)),
            _ => return Err(GeneratorError::KeypairMalformed),
        };
        let algorithm = match algorithm {
            "ed25519" => KeyAlgorithm::Ed25519,
            _ => return Err(GeneratorError::KeypairAlgorithm),
        };
        let encoding = match encoding {
            None => KeyEncoding::default(),
            Some("base64url") => KeyEncoding::Base64url,
            Some("base64") => KeyEncoding::Base64,
            Some("hex") => KeyEncoding::Hex,
            Some(_) => return Err(GeneratorError::KeypairEncoding),
        };
        Self::new(algorithm, public, encoding)
    }

    /// # Errors
    /// [`GeneratorError::KeypairPublic`] when `public` can't name a variable.
    pub fn new(
        algorithm: KeyAlgorithm,
        public: &str,
        encoding: KeyEncoding,
    ) -> Result<Self, GeneratorError> {
        let names_a_variable = public.len() <= 128
            && public.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && public
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !names_a_variable {
            return Err(GeneratorError::KeypairPublic);
        }
        Ok(Self {
            keypair: algorithm,
            public: public.to_owned(),
            encoding,
        })
    }

    /// The plain variable of the same Service that holds the public half.
    #[must_use]
    pub fn public_variable(&self) -> &str {
        &self.public
    }

    /// The private half made from `seed`, and its public half, each in this keypair's
    /// encoding.
    #[must_use]
    pub fn made_from(&self, seed: &[u8; 32]) -> (Zeroizing<String>, String) {
        let KeyAlgorithm::Ed25519 = self.keypair;
        let public = ed25519_dalek::SigningKey::from_bytes(seed)
            .verifying_key()
            .to_bytes();
        (
            Zeroizing::new(self.encoding.encode(seed)),
            self.encoding.encode(&public),
        )
    }

    /// Whether `text` is a public key this keypair could have made.
    #[must_use]
    pub fn admits_public(&self, text: &str) -> bool {
        let KeyAlgorithm::Ed25519 = self.keypair;
        self.encoding
            .decode(text)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .is_some_and(|bytes| ed25519_dalek::VerifyingKey::from_bytes(&bytes).is_ok())
    }
}

impl KeyEncoding {
    fn encode(self, bytes: &[u8]) -> String {
        match self {
            Self::Base64url => URL_SAFE_NO_PAD.encode(bytes),
            Self::Base64 => STANDARD.encode(bytes),
            Self::Hex => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }

    fn decode(self, text: &str) -> Option<Vec<u8>> {
        match self {
            Self::Base64url => URL_SAFE_NO_PAD.decode(text).ok(),
            Self::Base64 => STANDARD.decode(text).ok(),
            Self::Hex => {
                if !text.len().is_multiple_of(2)
                    || !text.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return None;
                }
                (0..text.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
                    .collect()
            }
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Base64url => "base64url",
            Self::Base64 => "base64",
            Self::Hex => "hex",
        }
    }
}

impl fmt::Display for Generator {
    /// The value as written, so a read shows what to type to ask for it again.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Characters(Characters { length, charset }) => {
                write!(formatter, "${{{{ secret({length}, \"{charset}\") }}}}")
            }
            Self::Keypair(Keypair {
                keypair: KeyAlgorithm::Ed25519,
                public,
                encoding,
            }) => write!(
                formatter,
                "${{{{ keypair(\"ed25519\", \"{public}\", \"{}\") }}}}",
                encoding.name()
            ),
            Self::Uuid(Uuid {
                uuid: UuidVersion::V4,
            }) => formatter.write_str("${{ uuid() }}"),
        }
    }
}

#[derive(Clone, Copy)]
enum Function {
    Secret,
    Keypair,
    Uuid,
}

fn whole_call(text: &str) -> Option<(Function, &str)> {
    let body = text.strip_prefix("${{")?.strip_suffix("}}")?.trim();
    if body.contains("{{") || body.contains("}}") {
        return None;
    }
    let (function, rest) = generator_call(body)?;
    Some((function, rest.strip_suffix(')')?))
}

fn generator_call(text: &str) -> Option<(Function, &str)> {
    [
        ("secret", Function::Secret),
        ("keypair", Function::Keypair),
        ("uuid", Function::Uuid),
    ]
    .into_iter()
    .find_map(|(name, function)| {
        let rest = text.strip_prefix(name)?.trim_start().strip_prefix('(')?;
        Some((function, rest))
    })
}

fn calls_generator(text: &str) -> bool {
    text.match_indices("${{").any(|(at, _)| {
        let escaped = at > 0 && text.as_bytes().get(at - 1) == Some(&b'$');
        let after = text.get(at + 3..).unwrap_or_default().trim_start();
        !escaped && generator_call(after).is_some()
    })
}

fn quoted(text: &str) -> Result<&str, GeneratorError> {
    text.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or(GeneratorError::Malformed)
}

/// The distinct characters `charset` names: single characters and `x-y` ranges. A
/// `-` first or last is itself. None is a quote or backslash, even inside a range
/// such as `!-~`, so a value pastes into a shell or connection string unescaped.
fn expand(charset: &str) -> Result<Vec<u8>, GeneratorError> {
    let bytes = charset.as_bytes();
    if !bytes.iter().all(u8::is_ascii_graphic) {
        return Err(GeneratorError::Charset);
    }
    let mut alphabet = Vec::new();
    let mut at = 0;
    while let Some(&first) = bytes.get(at) {
        match (bytes.get(at + 1), bytes.get(at + 2)) {
            (Some(b'-'), Some(&last)) => {
                if first > last {
                    return Err(GeneratorError::Charset);
                }
                alphabet.extend(first..=last);
                at += 3;
            }
            _ => {
                alphabet.push(first);
                at += 1;
            }
        }
    }
    alphabet.sort_unstable();
    alphabet.dedup();
    if alphabet.len() < 2
        || alphabet
            .iter()
            .any(|byte| matches!(byte, b'"' | b'\'' | b'\\'))
    {
        return Err(GeneratorError::Charset);
    }
    Ok(alphabet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Generator {
        Generator::parse(text).unwrap().unwrap()
    }

    fn characters(text: &str) -> Characters {
        match parsed(text) {
            Generator::Characters(characters) => characters,
            other @ (Generator::Keypair(_) | Generator::Uuid(_)) => panic!("{text} is {other}"),
        }
    }

    fn keypair(text: &str) -> Keypair {
        match parsed(text) {
            Generator::Keypair(keypair) => keypair,
            other @ (Generator::Characters(_) | Generator::Uuid(_)) => panic!("{text} is {other}"),
        }
    }

    fn decoded(text: &str) -> [u8; 32] {
        URL_SAFE_NO_PAD.decode(text).unwrap().try_into().unwrap()
    }

    #[test]
    fn secret_with_no_arguments_is_32_alphanumerics() {
        let generator = characters("${{ secret() }}");
        assert_eq!(generator.length(), 32);
        assert_eq!(generator.alphabet().len(), 62);
    }

    #[test]
    fn secret_takes_a_length_and_a_charset() {
        let generator = characters("${{secret( 48 , \"a-zA-Z\" )}}");
        assert_eq!(generator.length(), 48);
        assert_eq!(generator.alphabet().len(), 52);
        assert_eq!(characters("${{ secret(16) }}").alphabet().len(), 62);
    }

    #[test]
    fn a_charset_mixes_ranges_and_characters() {
        assert_eq!(
            characters("${{ secret(8, \"a-c_-\") }}").alphabet(),
            b"-_abc"
        );
        assert_eq!(characters("${{ secret(8, \"-ab\") }}").alphabet(), b"-ab");
    }

    #[test]
    fn written_back_it_parses_to_itself() {
        let generator = parsed("${{ secret(40, \"a-f0-9\") }}");
        assert_eq!(parsed(&generator.to_string()), generator);
    }

    #[test]
    fn a_stored_generator_is_checked_as_written_ones_are() {
        let stored: Generator = serde_json::from_str(r#"{"length":32,"charset":"a-z"}"#).unwrap();
        assert_eq!(stored, Generator::new(32, "a-z").unwrap());
        assert!(serde_json::from_str::<Generator>(r#"{"length":3,"charset":"a-z"}"#).is_err());
        assert!(serde_json::from_str::<Generator>(r#"{"length":32,"charset":"a"}"#).is_err());
        assert!(serde_json::from_str::<Generator>(r#"{"length":32,"charset":"a'b"}"#).is_err());
    }

    #[test]
    fn keypair_names_its_public_variable_and_defaults_to_base64url() {
        let generated = keypair("${{ keypair(\"ed25519\", \"RELAY_PUBLIC_KEY\") }}");
        assert_eq!(generated.public_variable(), "RELAY_PUBLIC_KEY");
        assert_eq!(generated.encoding, KeyEncoding::Base64url);
        assert_eq!(
            keypair("${{keypair( \"ed25519\" , \"PUB\" , \"hex\" )}}").encoding,
            KeyEncoding::Hex
        );
    }

    #[test]
    fn a_keypair_written_back_parses_to_itself_and_stores_as_it_reads() {
        for text in [
            "${{ keypair(\"ed25519\", \"PUB\") }}",
            "${{ keypair(\"ed25519\", \"PUB\", \"base64\") }}",
        ] {
            let generator = parsed(text);
            assert_eq!(parsed(&generator.to_string()), generator);
            let stored = serde_json::to_string(&generator).unwrap();
            assert_eq!(
                serde_json::from_str::<Generator>(&stored).unwrap(),
                generator
            );
        }
        assert_eq!(
            serde_json::to_string(&parsed("${{ keypair(\"ed25519\", \"PUB\") }}")).unwrap(),
            r#"{"keypair":"ed25519","public":"PUB","encoding":"base64url"}"#
        );
        assert!(
            serde_json::from_str::<Generator>(
                r#"{"keypair":"ed25519","public":"1PUB","encoding":"hex"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn an_ed25519_keypair_matches_sentry_relays_credentials() {
        let relay = keypair("${{ keypair(\"ed25519\", \"RELAY_PUBLIC_KEY\") }}");
        let seed = decoded("OvXFVm1tIUi8xDTuyHX1SSqdMc8nCt2qU9IUaH5p7oU");
        let (secret, public) = relay.made_from(&seed);
        assert_eq!(
            secret.as_str(),
            "OvXFVm1tIUi8xDTuyHX1SSqdMc8nCt2qU9IUaH5p7oU"
        );
        assert_eq!(public, "JOaR2bHZ31zYjFojC7UhPOidzfT3qOQgT9WEBw1JAKU");
        assert!(relay.admits_public(&public));
    }

    #[test]
    fn each_encoding_writes_both_halves_and_admits_only_its_own_public_keys() {
        let seed = decoded("OvXFVm1tIUi8xDTuyHX1SSqdMc8nCt2qU9IUaH5p7oU");
        let hex = keypair("${{ keypair(\"ed25519\", \"PUB\", \"hex\") }}");
        let (secret, public) = hex.made_from(&seed);
        assert_eq!(secret.len(), 64);
        assert_eq!(
            public,
            "24e691d9b1d9df5cd88c5a230bb5213ce89dcdf4f7a8e4204fd584070d4900a5"
        );
        assert!(hex.admits_public(&public));
        let base64 = keypair("${{ keypair(\"ed25519\", \"PUB\", \"base64\") }}");
        let (_, public) = base64.made_from(&seed);
        assert_eq!(public, "JOaR2bHZ31zYjFojC7UhPOidzfT3qOQgT9WEBw1JAKU=");
        assert!(base64.admits_public(&public));
        let url = keypair("${{ keypair(\"ed25519\", \"PUB\") }}");
        for refused in [
            "JOaR2bHZ31zYjFojC7UhPOidzfT3qOQgT9WEBw1JAKU=",
            "JOaR2bHZ31zYjFojC7UhPOidzfT3qOQgT9WEBw1JA",
            "${{ web.KEY }}",
            "",
        ] {
            assert!(!url.admits_public(refused), "{refused}");
        }
    }

    #[test]
    fn bad_keypair_arguments_are_refused() {
        for (text, error) in [
            ("${{ keypair() }}", GeneratorError::KeypairMalformed),
            (
                "${{ keypair(\"ed25519\") }}",
                GeneratorError::KeypairMalformed,
            ),
            (
                "${{ keypair(ed25519, PUB) }}",
                GeneratorError::KeypairMalformed,
            ),
            (
                "${{ keypair(\"ed25519\", \"A\", \"hex\", \"x\") }}",
                GeneratorError::KeypairMalformed,
            ),
            (
                "${{ keypair(\"rsa\", \"PUB\") }}",
                GeneratorError::KeypairAlgorithm,
            ),
            (
                "${{ keypair(\"ed25519\", \"1PUB\") }}",
                GeneratorError::KeypairPublic,
            ),
            (
                "${{ keypair(\"ed25519\", \"\") }}",
                GeneratorError::KeypairPublic,
            ),
            (
                "${{ keypair(\"ed25519\", \"PUB\", \"pem\") }}",
                GeneratorError::KeypairEncoding,
            ),
            (
                "x ${{ keypair(\"ed25519\", \"PUB\") }}",
                GeneratorError::NotWhole,
            ),
        ] {
            assert_eq!(Generator::parse(text), Err(error), "{text}");
        }
        assert_eq!(
            Generator::parse("$${{ keypair(\"ed25519\", \"PUB\") }}"),
            Ok(None)
        );
    }

    /// Each shape a variable is stored in today, from Working, Saved and Applied State
    /// and from Sync bases, with the generator and lifecycle it reads as.
    const STORED: &[(&str, &str, bool, bool)] = &[
        (
            "plain literal",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"p1:x","value":{"kind":"literal","value":"x"}}"#,
            false,
            false,
        ),
        (
            "template",
            r#"{"id":"v","key":"K","description":null,"exported":true,"valueFingerprint":"p1:t","value":{"kind":"template","parts":[{"kind":"text","value":"http://"},{"kind":"ref","owner":{"scope":"service","lineageId":"l"},"key":"HOST"}]}}"#,
            false,
            false,
        ),
        (
            "emptied template base",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"p1:t","value":{"kind":"template","parts":[]}}"#,
            false,
            false,
        ),
        (
            "generated, made",
            r#"{"id":"v","key":"K","description":"d","exported":false,"valueFingerprint":"p1:g","value":{"kind":"literal","value":"abcdefgh"},"generated":{"length":8,"charset":"a-z"}}"#,
            true,
            false,
        ),
        (
            "generated, awaiting its value",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"generating","value":{"kind":"literal","value":""},"generated":{"length":32,"charset":"a-zA-Z0-9"}}"#,
            true,
            true,
        ),
        (
            "emptied generated base",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"p1:g","value":{"kind":"literal","value":""},"generated":{"length":32,"charset":"a-z"}}"#,
            true,
            true,
        ),
        (
            "secret, redacted",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"s1:k","value":{"kind":"secret","encryptedValue":null}}"#,
            false,
            false,
        ),
        (
            "secret, client-sealed",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"s1:k","value":{"kind":"secret","encryptedValue":{"sealedFor":"00000000-0000-4000-8000-000000000002","value":{"sealed":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+Pw==","scope":{"service":"00000000-0000-4000-8000-000000000003"},"key":"K"}}}}"#,
            false,
            false,
        ),
        (
            "secret, legacy",
            r#"{"id":"v1","key":"K","description":null,"exported":false,"valueFingerprint":"v1:ab","value":{"kind":"secret","encryptedValue":{"version":1,"iv":"aXY=","tag":"dGFn","ciphertext":"Y3Q="}}}"#,
            false,
            false,
        ),
        (
            "secret without a value",
            r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"secret_without_value"}}"#,
            false,
            false,
        ),
    ];

    #[test]
    fn every_stored_variable_shape_keeps_its_bytes_and_lifecycle() {
        for &(shape, stored, generated, awaits) in STORED {
            let variable: crate::config::SavedVariableIntent =
                serde_json::from_str(stored).unwrap_or_else(|error| panic!("{shape}: {error}"));
            assert_eq!(serde_json::to_string(&variable).unwrap(), stored, "{shape}");
            assert_eq!(variable.generator().is_some(), generated, "{shape}");
            assert_eq!(variable.awaits_value(), awaits, "{shape}");
        }
    }

    /// Only a secret without a value has no fingerprint. A variable that disagrees never
    /// reads, so no writer that skips parsing can store one.
    #[test]
    fn a_variable_whose_fingerprint_disagrees_with_its_value_never_reads() {
        for (shape, stored) in [
            (
                "secret without a value, with a fingerprint",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"f","value":{"kind":"secret_without_value"}}"#,
            ),
            (
                "literal without one",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"literal","value":"x"}}"#,
            ),
            (
                "template without one",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"template","parts":[]}}"#,
            ),
            (
                "secret without one",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"secret","encryptedValue":null}}"#,
            ),
            (
                "generated without one",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"literal","value":"x"},"generated":{"length":32,"charset":"a-z"}}"#,
            ),
        ] {
            assert!(
                serde_json::from_str::<crate::config::SavedVariableIntent>(stored).is_err(),
                "{shape} read"
            );
        }
    }

    /// A marker beside a secret says how a person's browser made it, so each copy
    /// makes its own; beside a template it reads and is gone, never written back.
    #[test]
    fn a_marker_is_kept_beside_a_secret_and_dropped_beside_a_template() {
        for (shape, stored, kept) in [
            (
                "secret",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"s1:k","value":{"kind":"secret","encryptedValue":null},"generated":{"length":32,"charset":"a-z"}}"#,
                true,
            ),
            (
                "secret without a value",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"","value":{"kind":"secret_without_value"},"generated":{"length":32,"charset":"a-z"}}"#,
                true,
            ),
            (
                "template",
                r#"{"id":"v","key":"K","description":null,"exported":false,"valueFingerprint":"p1:t","value":{"kind":"template","parts":[]},"generated":{"length":32,"charset":"a-z"}}"#,
                false,
            ),
        ] {
            let variable: crate::config::SavedVariableIntent =
                serde_json::from_str(stored).unwrap();
            assert_eq!(variable.generator().is_some(), kept, "{shape}");
            assert_eq!(
                serde_json::to_string(&variable)
                    .unwrap()
                    .contains("generated"),
                kept,
                "{shape}"
            );
        }
    }

    #[test]
    fn uuid_takes_no_arguments_and_stores_as_it_reads() {
        let generator = parsed("${{uuid( )}}");
        assert_eq!(generator, Generator::Uuid(Uuid::default()));
        assert_eq!(generator.to_string(), "${{ uuid() }}");
        let stored = serde_json::to_string(&generator).unwrap();
        assert_eq!(stored, r#"{"uuid":"v4"}"#);
        assert_eq!(
            serde_json::from_str::<Generator>(&stored).unwrap(),
            generator
        );
        for text in ["${{ uuid(4) }}", "${{ uuid(\"v4\") }}"] {
            assert_eq!(
                Generator::parse(text),
                Err(GeneratorError::UuidMalformed),
                "{text}"
            );
        }
        assert_eq!(
            Generator::parse("relay-${{ uuid() }}"),
            Err(GeneratorError::NotWhole)
        );
    }

    #[test]
    fn a_uuid_is_version_4_whatever_its_bytes() {
        for bytes in [[0_u8; 16], [0xff; 16]] {
            let made = Uuid::default().made_from(bytes);
            let read = uuid::Uuid::parse_str(&made).unwrap();
            assert_eq!(read.get_version_num(), 4);
            assert_eq!(read.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(made, read.hyphenated().to_string());
        }
        assert_eq!(
            Uuid::default().made_from([0; 16]),
            "00000000-0000-4000-8000-000000000000"
        );
    }

    #[test]
    fn text_without_a_secret_call_is_ordinary() {
        for text in [
            "plain",
            "${{ PASSWORD }}",
            "${{ db.secret }}",
            "${{ uuid }}",
            "${{ uuid.KEY }}",
            "$${{ secret() }}",
            "secret(32)",
        ] {
            assert_eq!(Generator::parse(text), Ok(None), "{text}");
        }
    }

    #[test]
    fn a_secret_call_beside_other_text_is_refused() {
        assert_eq!(
            Generator::parse("pre-${{ secret() }}"),
            Err(GeneratorError::NotWhole)
        );
        assert_eq!(
            Generator::parse("${{ secret() }}${{ secret() }}"),
            Err(GeneratorError::NotWhole)
        );
    }

    #[test]
    fn bad_arguments_are_refused() {
        for (text, error) in [
            ("${{ secret(x) }}", GeneratorError::Malformed),
            ("${{ secret(32, a-z) }}", GeneratorError::Malformed),
            ("${{ secret(-1) }}", GeneratorError::Malformed),
            ("${{ secret(7) }}", GeneratorError::Length),
            ("${{ secret(257) }}", GeneratorError::Length),
            ("${{ secret(99999999) }}", GeneratorError::Length),
            ("${{ secret(32, \"a\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"aaaa\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"z-a\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"a b\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"é-z\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"a'b\") }}", GeneratorError::Charset),
            ("${{ secret(32, \"!-~\") }}", GeneratorError::Charset),
        ] {
            assert_eq!(Generator::parse(text), Err(error), "{text}");
        }
    }
}
