//! The online template catalog, read at `PLOYZ_TEMPLATES_URL` (by default getployz/templates on
//! GitHub Pages). Nothing is kept between reads: when the catalog can't be reached, the read fails.

use std::time::Duration;

use ployz_core::{Hint, RpcError, RpcErrorCode};
use ployz_store::{TemplateIndex, TemplateSpec, template_catalog};
use reqwest::Url;

const DEFAULT_URL: &str = "https://getployz.github.io/templates/index.json";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The catalog's `index.json`, and where the files it names sit.
pub struct Catalog {
    url: Url,
    client: reqwest::Client,
}

impl Catalog {
    /// The catalog at `PLOYZ_TEMPLATES_URL`, else the default.
    ///
    /// # Errors
    /// Returns `invalid_argument` when `PLOYZ_TEMPLATES_URL` is not a URL.
    pub fn from_env() -> Result<Self, RpcError> {
        let configured = std::env::var("PLOYZ_TEMPLATES_URL").ok();
        let raw = configured
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .unwrap_or(DEFAULT_URL);
        let url = Url::parse(raw).map_err(|_| {
            RpcError::new(
                RpcErrorCode::InvalidArgument,
                format!("PLOYZ_TEMPLATES_URL isn't a URL: {raw}"),
            )
            .with_hint(Hint::Next(
                "Set it to a catalog's index.json, such as https://getployz.github.io/templates/index.json"
                    .to_owned(),
            ))
        })?;
        let client = ployz_core::http_client_builder()
            .timeout(TIMEOUT)
            .build()
            .map_err(|err| RpcError::new(RpcErrorCode::Internal, err.to_string()))?;
        Ok(Self { url, client })
    }

    /// The templates this release can install.
    ///
    /// # Errors
    /// Returns `unavailable` when the catalog can't be reached or read.
    pub async fn index(&self) -> Result<TemplateIndex, RpcError> {
        let bytes = self.get(&self.url).await?;
        template_catalog::parse_index(&bytes).map_err(|_| self.unreadable())
    }

    /// The latest version of template `id`, as `variant` or its default variant.
    ///
    /// # Errors
    /// Returns `not_found` for an ID or variant the catalog lacks, and `unavailable` when the
    /// catalog can't be reached or the spec can't be read.
    pub async fn spec(&self, id: &str, variant: Option<&str>) -> Result<TemplateSpec, RpcError> {
        self.spec_at(id, variant, None).await
    }

    /// Version `version` of template `id`, else its latest.
    ///
    /// # Errors
    /// As [`Self::spec`]; a version the catalog never had is `unavailable`.
    pub async fn spec_at(
        &self,
        id: &str,
        variant: Option<&str>,
        version: Option<std::num::NonZeroU32>,
    ) -> Result<TemplateSpec, RpcError> {
        let index = self.index().await?;
        let mut entry = template_catalog::find(&index, id)?.clone();
        if let Some(version) = version {
            entry.version = version;
        }
        let entry = &entry;
        let variant = entry.variant(variant)?;
        let url = self
            .url
            .join(&entry.spec_path(variant))
            .map_err(|_| self.unreadable())?;
        let bytes = self.get(&url).await?;
        template_catalog::parse_spec(entry, variant, &bytes)
            .map_err(|err| RpcError::new(RpcErrorCode::Unavailable, err.message))
    }

    async fn get(&self, url: &Url) -> Result<Vec<u8>, RpcError> {
        let response = self
            .client
            .get(url.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| self.unreachable())?;
        Ok(response
            .bytes()
            .await
            .map_err(|_| self.unreachable())?
            .to_vec())
    }

    fn unreachable(&self) -> RpcError {
        RpcError::new(
            RpcErrorCode::Unavailable,
            format!("Can't reach the template catalog at {}.", self.url),
        )
        .with_hint(Hint::Next(
            "Check your connection and try again, or set PLOYZ_TEMPLATES_URL to a mirror."
                .to_owned(),
        ))
    }

    fn unreadable(&self) -> RpcError {
        RpcError::new(
            RpcErrorCode::Unavailable,
            format!(
                "The template catalog at {} isn't one Ployz can read.",
                self.url
            ),
        )
        .with_hint(Hint::Next(
            "Set PLOYZ_TEMPLATES_URL to a catalog's index.json, or unset it.".to_owned(),
        ))
    }
}
