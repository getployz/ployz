//! An Install Line's code: Cloud serves the key its fingerprint names, which this Server
//! checks before it trusts anything, and trades the code for one Server's enrollment token.

use std::path::{Path, PathBuf};

use ployz_core::first_key::LineKey;
use ployz_core::{CloudEnrollToken, InstallCode, RpcErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::cloud::origin::CloudOrigin;
use crate::failure::Failure;

const NEW_CODE: &str = "Copy a new install command from Ployz Cloud.";

/// The key `code` names, as Cloud serves it, refused unless it hashes to the code's
/// fingerprint: Cloud can't choose the key this Server trusts.
///
/// # Errors
/// Refuses when Cloud can't be reached, has no key for the code, or serves another key.
pub(crate) async fn key(cloud: &CloudOrigin, code: &InstallCode) -> Result<LineKey, Failure> {
    #[derive(Deserialize)]
    struct Served {
        key: String,
    }
    let served: Served = post(
        &cloud.install_key_url(),
        &json!({ "fingerprint": code.fingerprint() }),
    )
    .await?;
    if !code.names(&served.key) {
        return Err(Failure::coded(
            RpcErrorCode::Conflict,
            "Ployz Cloud served a key that doesn't match this code, so this Server trusts nothing from it. Nothing was installed.",
        ));
    }
    crate::first_key_line::parse(&served.key)
}

#[derive(Serialize, Deserialize)]
struct Kept {
    code: String,
    token: String,
}

fn digest(code: &InstallCode) -> String {
    hex::encode(Sha256::digest(code.reveal().as_bytes()))
}

/// The token this Server already traded `code` for, kept beside `data_dir`: running the
/// line again, as after an approval, takes no second Server from the code.
///
/// # Errors
/// Refuses a kept token that doesn't read.
pub(crate) fn kept(
    code: &InstallCode,
    data_dir: &Path,
) -> Result<Option<CloudEnrollToken>, Failure> {
    std::fs::read(kept_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .filter(|kept| kept.code == digest(code))
        .map(|kept| CloudEnrollToken::parse(kept.token))
        .transpose()
        .map_err(Failure::from)
}

/// This Server's enrollment token for `code`, from Cloud, kept beside `data_dir`.
///
/// # Errors
/// Refuses when Cloud refuses the code, or the token can't be kept.
pub(crate) async fn token(
    cloud: &CloudOrigin,
    code: &InstallCode,
    data_dir: &Path,
) -> Result<CloudEnrollToken, Failure> {
    let path = kept_path(data_dir);
    #[derive(Deserialize)]
    struct Traded {
        token: String,
    }
    let traded: Traded = post(&cloud.install_code_url(), &json!({ "code": code.reveal() })).await?;
    let kept = serde_json::to_vec(&Kept {
        code: digest(code),
        token: traded.token.clone(),
    })
    .map_err(|error| Failure::caused(RpcErrorCode::Internal, "Could not keep the token", error))?;
    crate::atomic_file::replace(&path, &kept, 0o600).map_err(|error| {
        Failure::caused(
            RpcErrorCode::Internal,
            format!("Could not write {}", path.display()),
            std::io::Error::from(error),
        )
    })?;
    Ok(CloudEnrollToken::parse(traded.token)?)
}

fn kept_path(data_dir: &Path) -> PathBuf {
    let mut name = data_dir.file_name().unwrap_or_default().to_os_string();
    name.push("-install-code.json");
    data_dir.with_file_name(name)
}

async fn post<T: serde::de::DeserializeOwned>(
    url: &str,
    body: &serde_json::Value,
) -> Result<T, Failure> {
    let unreachable = |error: reqwest::Error| {
        Failure::caused(
            RpcErrorCode::Unavailable,
            "Could not reach Ployz Cloud. Check this Server's outbound internet access.",
            error.without_url(),
        )
    };
    let http = crate::cloud::http::builder(crate::cloud::http::REQUEST_TIMEOUT)
        .build()
        .map_err(unreachable)?;
    let answer = http
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(unreachable)?;
    let status = answer.status();
    let bytes = answer.bytes().await.map_err(unreachable)?;
    match status.as_u16() {
        200..=299 => serde_json::from_slice(&bytes).map_err(|error| {
            Failure::caused(
                RpcErrorCode::Internal,
                "Ployz Cloud's answer didn't read",
                error,
            )
        }),
        401 | 404 => Err(Failure::coded(
            RpcErrorCode::Unauthenticated,
            format!("This code is unknown, used up or expired. {NEW_CODE}"),
        )),
        status => Err(Failure::coded(
            crate::cloud::reply::status_code(status),
            crate::cloud::reply::answered(
                "Ployz Cloud answered",
                status,
                &String::from_utf8_lossy(&bytes),
            ),
        )),
    }
}
