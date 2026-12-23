use base64::Engine as _;
use clap::{ArgMatches, Command};
use ployz_core::IngressHost;
use ployz_core::authority::login::{LoginApproval, LoginNonce, LoginTerms};
use ployz_core::authority::{Signed, SignerKey, Timestamp};
use serde::Serialize;

use super::{Error, config_path, leaf_matches, required, route, runtime};
use crate::cli::{base, positional, value};
use crate::device::DeviceSigning;

pub(super) fn command(command: Command) -> Command {
    base(
        command,
        "Open a domain behind a Ployz login with no user header, signed in with this computer's device key",
    )
    .arg(positional("hostname", true).help("The domain, like grafana.acme.com"))
    .arg(
        value("path", None)
            .value_name("PATH")
            .default_value("/")
            .help("Where on the domain to land, like /dashboards"),
    )
}

#[derive(Serialize)]
struct Opened {
    hostname: IngressHost,
    url: String,
    expires_at: Timestamp,
}

pub(super) fn open(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let hostname = IngressHost::parse(required(matches, "hostname")?.trim().to_ascii_lowercase())
        .map_err(|_| Error::usage("Expected a hostname, like grafana.acme.com"))?;
    let path = required(matches, "path")?;
    if !path.starts_with('/') || path.starts_with("//") {
        return Err(Error::usage("--path starts with one /, like /dashboards"));
    }
    let signing = DeviceSigning::load(&crate::device::key::path(&config_path(matches)?))?
        .ok_or_else(|| {
            Error::usage(
                "This computer has no device key to sign in with. Run this on an approved device.",
            )
        })?;
    let context = matches.get_one::<String>("context").map(String::as_str);
    let cluster = runtime()?
        .block_on(async {
            let mut client = route::connect_full(matches, context).await?;
            Ok::<_, Error>(client.confirm_entry().await?)
        })?
        .and_then(ployz_core::Sealing::held_key)
        .ok_or_else(|| {
            Error::coded(
                ployz_core::RpcErrorCode::Unavailable,
                "The Server this CLI reached holds no Sealing Key, so there's nothing to sign in to yet.",
            )
        })?;
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(Error::command)?;
    let approval = signing.sign(&LoginApproval::drafted(&LoginTerms {
        cluster,
        hostname: hostname.clone(),
        nonce: LoginNonce::from_bytes(nonce),
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(signing.device_key()),
    }))?;
    let opened = Opened {
        url: format!(
            "https://{hostname}/.ployz/callback#{}",
            fragment(&approval, &path)?
        ),
        expires_at: approval.open().map_err(Error::command)?.expires_at,
        hostname,
    };
    super::login::open_browser(&opened.url);
    out.done(&opened, format_args!("Opening {}", opened.hostname))
        .map_err(Into::into)
}

fn fragment(approval: &Signed<LoginApproval>, to: &str) -> Result<String, Error> {
    let json = serde_json::to_vec(approval).map_err(Error::command)?;
    Ok(url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "approval",
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json),
        )
        .append_pair("to", to)
        .finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fragment_carries_the_signed_approval_and_the_path_back() {
        let signing = DeviceSigning::from_seed(&[7; 32]);
        let approval = signing
            .sign(&LoginApproval::drafted(&LoginTerms {
                cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
                hostname: IngressHost::parse("grafana.acme.com").unwrap(),
                nonce: LoginNonce::from_bytes([5; 16]),
                issued_at: Timestamp::now(),
                signer: SignerKey::Device(signing.device_key()),
            }))
            .unwrap();
        let fragment = fragment(&approval, "/d/a b?x=1&y").unwrap();
        let pairs: std::collections::BTreeMap<String, String> =
            url::form_urlencoded::parse(fragment.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(pairs.get("to").map(String::as_str), Some("/d/a b?x=1&y"));
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(pairs.get("approval").unwrap())
            .unwrap();
        let back: Signed<LoginApproval> = serde_json::from_slice(&json).unwrap();
        assert_eq!(back.open().unwrap(), approval.open().unwrap());
    }
}
