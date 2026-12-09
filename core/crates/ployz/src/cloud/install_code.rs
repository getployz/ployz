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
    key: String,
    #[serde(default, deserialize_with = "OrganizationSlug::or_none")]
    organization: Option<OrganizationSlug>,
}

pub(crate) struct KeptCode {
    pub(crate) token: CloudEnrollToken,
    pub(crate) key: LineKey,
    pub(crate) organization: Option<OrganizationSlug>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OrganizationSlug(String);

impl OrganizationSlug {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    fn or_none<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Self>, D::Error> {
        let slug = Option::<String>::deserialize(deserializer)?;
        Ok(slug
            .filter(|slug| {
                !slug.is_empty()
                    && slug.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            })
            .map(Self))
    }
}

fn digest(code: &InstallCode) -> String {
    hex::encode(Sha256::digest(code.reveal().as_bytes()))
}

pub(crate) fn kept(code: &InstallCode, data_dir: &Path) -> Result<Option<KeptCode>, Failure> {
    let Some(kept) = std::fs::read(kept_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .filter(|kept| kept.code == digest(code))
    else {
        return Ok(None);
    };
    Ok(Some(KeptCode {
        token: CloudEnrollToken::parse(kept.token)?,
        key: crate::first_key_line::parse(&kept.key)?,
        organization: kept.organization,
    }))
}

pub(crate) async fn token(
    cloud: &CloudOrigin,
    code: &InstallCode,
    key: LineKey,
    data_dir: &Path,
) -> Result<KeptCode, Failure> {
    let path = kept_path(data_dir);
    #[derive(Deserialize)]
    struct Traded {
        token: String,
        #[serde(default, deserialize_with = "OrganizationSlug::or_none")]
        organization: Option<OrganizationSlug>,
    }
    let traded: Traded = post(&cloud.install_code_url(), &json!({ "code": code.reveal() })).await?;
    let kept = serde_json::to_vec(&Kept {
        code: digest(code),
        token: traded.token.clone(),
        key: key.to_string(),
        organization: traded.organization.clone(),
    })
    .map_err(|error| Failure::caused(RpcErrorCode::Internal, "Could not keep the token", error))?;
    crate::atomic_file::replace(&path, &kept, 0o600).map_err(|error| {
        Failure::caused(
            RpcErrorCode::Internal,
            format!("Could not write {}", path.display()),
            std::io::Error::from(error),
        )
    })?;
    Ok(KeptCode {
        token: CloudEnrollToken::parse(traded.token)?,
        key,
        organization: traded.organization,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_rerun_reads_back_the_key_its_code_named() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = CloudOrigin::new(&format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            tokio::io::AsyncReadExt::read(&mut stream, &mut request)
                .await
                .unwrap();
            let body = br#"{"token":"pmet_traded","organization":"acme"}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tokio::io::AsyncWriteExt::write_all(&mut stream, &[head.as_bytes(), body].concat())
                .await
                .unwrap();
        });
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("ployz");
        let code = InstallCode::parse("abcdefghijklmnopqrstuvwx").unwrap();
        let key = LineKey::Device {
            key: ployz_core::DeviceKey::from_bytes([3; 32]),
        };
        token(&origin, &code, key.clone(), &data_dir).await.unwrap();
        let kept = kept(&code, &data_dir).unwrap().unwrap();
        assert_eq!(kept.key, key);
        assert_eq!(
            kept.organization.as_ref().map(OrganizationSlug::as_str),
            Some("acme")
        );
    }
}
