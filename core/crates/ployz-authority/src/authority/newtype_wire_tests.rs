/// Wire strings and refusal texts of the hex and base64 newtypes: replicated, signed and
/// sealed values spell these exactly, and `decode::reason` reads the refusal text.
#[test]
fn hex_and_base64_newtypes_keep_their_wire_strings_and_refusals() {
    use crate::ValueError;
    use crate::authority::{deploy::PayloadDigest, keys::SigningPublicKey, rule::BuiltImageDigest};
    use crate::{
        AttestKey, Ciphertext, FoundingClaim, RuleId, SealedSealingKey, SealingKeyBackup,
        canonical::StepDigest,
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    fn wire<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
        value: &T,
        text: &str,
    ) {
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!(text)
        );
        assert_eq!(
            &serde_json::from_value::<T>(serde_json::json!(text)).unwrap(),
            value
        );
    }

    let hex32 = "07".repeat(32);
    let refused = |error: ValueError| error.to_string();
    wire(&PayloadDigest::parse(&hex32).unwrap(), &hex32);
    wire(&StepDigest::parse(&hex32).unwrap(), &hex32);
    wire(&SigningPublicKey::parse(&hex32).unwrap(), &hex32);
    wire(&AttestKey::parse(&hex32).unwrap(), &hex32);
    wire(&RuleId::parse(&"07".repeat(16)).unwrap(), &"07".repeat(16));
    wire(
        &BuiltImageDigest::parse(&format!("sha256:{hex32}")).unwrap(),
        &format!("sha256:{hex32}"),
    );
    assert_eq!(
        refused(PayloadDigest::parse("zz").unwrap_err()),
        r#"invalid payload digest: 64 lowercase hex digits"#
    );
    assert_eq!(
        refused(StepDigest::parse("zz").unwrap_err()),
        r#"invalid step digest: 64 lowercase hex digits"#
    );
    assert_eq!(
        refused(SigningPublicKey::parse("zz").unwrap_err()),
        r#"invalid signing key: 64 lowercase hex digits"#
    );
    assert_eq!(
        refused(RuleId::parse("zz").unwrap_err()),
        r#"invalid rule ID: lowercase hex of 16 bytes"#
    );
    assert_eq!(
        refused(BuiltImageDigest::parse("zz").unwrap_err()),
        r#"invalid image digest: sha256:lowercase hex of 32 bytes"#
    );
    assert!(PayloadDigest::parse(&"ab".repeat(32)).is_ok());
    assert!(PayloadDigest::parse(&"AB".repeat(32)).is_err());
    assert!(BuiltImageDigest::parse(&hex32).is_err());

    let sealing: crate::SealingPublicKey =
        serde_json::from_value(serde_json::json!(STANDARD.encode([7; 32]))).unwrap();
    wire(&sealing, &STANDARD.encode([7; 32]));
    let claim = FoundingClaim::of_pairing("ppair_fake");
    wire(&claim, &claim.to_string());
    wire(&SealedSealingKey::from_bytes(vec![1, 2, 3]), "AQID");
    wire(&SealingKeyBackup::from_bytes(vec![1, 2, 3]), "AQID");
    wire(
        &Ciphertext::from_bytes(vec![9; 48]),
        &STANDARD.encode([9; 48]),
    );
    let key = |text: &str| serde_json::from_value::<crate::SealingPublicKey>(text.into());
    assert!(
        key("AAAA")
            .unwrap_err()
            .to_string()
            .starts_with(r#"invalid Sealing public key: 32 bytes in base64"#)
    );
    assert!(
        serde_json::from_value::<FoundingClaim>("AAAA".into())
            .unwrap_err()
            .to_string()
            .starts_with(r#"invalid Founding Claim: 32 bytes in base64"#)
    );
    assert!(
        serde_json::from_value::<SealedSealingKey>("!!".into())
            .unwrap_err()
            .to_string()
            .starts_with(r#"invalid sealed Sealing Key: base64"#)
    );
    assert!(
        serde_json::from_value::<SealingKeyBackup>("!!".into())
            .unwrap_err()
            .to_string()
            .starts_with(r#"invalid Sealing Key backup: base64"#)
    );
    let short = STANDARD.encode([9; 47]);
    assert!(
        serde_json::from_value::<Ciphertext>(short.into())
            .unwrap_err()
            .to_string()
            .starts_with("invalid sealed value: base64 of at least 48 bytes")
    );
}
