use ployz_core::RpcErrorCode;
use ployz_core::authority::trusted_key::{PasskeyAlgorithm, RelyingParty};
use ployz_core::authority::{Passkey, PasskeyAccount, PasskeyPublicKey};

use super::{Yours, chosen};

fn passkey(key: u8) -> Passkey {
    Passkey {
        credential_id: serde_json::from_value(serde_json::json!("AQID")).unwrap(),
        public_key: PasskeyPublicKey::parse(
            PasskeyAlgorithm::Eddsa,
            crate::device::key::public(&[key; 32]).as_bytes(),
        )
        .unwrap(),
        account: PasskeyAccount::parse("nick@example.com").unwrap(),
        relying_party: RelyingParty::of(&"https://cloud.example.com".parse().unwrap()).unwrap(),
    }
}

fn yours(key: u8) -> Yours {
    Yours {
        passkey: passkey(key),
        added: "2026-12-01T09:00:00.000Z".to_owned(),
        entry_trusts: None,
    }
}

fn add(extra: &[&str]) -> clap::ArgMatches {
    let mut argv = vec![
        "ployz",
        "--ployz-config",
        "/nonexistent/ployz/config.yaml",
        "server",
        "add",
        "root@web-1",
    ];
    argv.extend(extra);
    crate::cli::command().try_get_matches_from(argv).unwrap()
}

#[test]
fn a_run_that_cant_ask_stops_and_names_each_passkey_and_both_flags() {
    let account = [yours(3), yours(5)];
    let report = chosen(&add(&[]), &account).unwrap_err().report();
    assert_eq!(report.code, RpcErrorCode::ConfirmationRequired);
    let details = &report.details;
    let listed: Vec<String> = details["passkeys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|offered| offered["check_code"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        listed,
        account
            .iter()
            .map(|yours| yours.check_code().to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        details["flags"],
        serde_json::json!(["--trust-passkey", "--no-passkeys"])
    );
}

#[test]
fn the_named_passkeys_are_the_ones_trusted() {
    let account = [yours(3), yours(5)];
    let named = account[1].check_code().to_string();
    let trusted = chosen(&add(&["--trust-passkey", &named]), &account).unwrap();
    assert_eq!(trusted, vec![account[1].passkey.clone()]);
}

#[test]
fn opting_out_trusts_none() {
    assert!(
        chosen(&add(&["--no-passkeys"]), &[yours(3)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_code_that_isnt_yours_is_refused_before_anything_enrolls() {
    let stranger = yours(9).check_code().to_string();
    let report = chosen(&add(&["--trust-passkey", &stranger]), &[yours(3)])
        .unwrap_err()
        .report();
    assert_eq!(report.code, RpcErrorCode::NotFound);
}

#[test]
fn an_account_without_passkeys_needs_no_choice() {
    assert!(chosen(&add(&[]), &[]).unwrap().is_empty());
}
