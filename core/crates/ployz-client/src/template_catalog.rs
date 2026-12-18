//! The online template catalog, read at `PLOYZ_TEMPLATES_URL` (by default getployz/templates on
//! GitHub Pages). Nothing is kept between reads: when the catalog can't be reached, the read fails.

use std::num::NonZeroU32;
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
        Self::at(raw)
    }

    /// The catalog whose `index.json` is at `raw`.
    ///
    /// # Errors
    /// Returns `invalid_argument` when `raw` is not a URL.
    pub fn at(raw: &str) -> Result<Self, RpcError> {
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
        let index = self.index().await?;
        let entry = template_catalog::find(&index, id)?;
        let variant = entry.variant(variant)?;
        let bytes = self.get(&self.join(&entry.spec_path(variant))?).await?;
        template_catalog::parse_spec(entry, variant, &bytes)
            .map_err(|err| RpcError::new(RpcErrorCode::Unavailable, err.message))
    }

    /// Version `version` of template `id` as it was published, in that version's default variant.
    ///
    /// # Errors
    /// Returns `not_found` for an ID or version the catalog never had, and `unavailable` when
    /// the catalog can't be reached or the spec can't be read.
    pub async fn spec_at(&self, id: &str, version: NonZeroU32) -> Result<TemplateSpec, RpcError> {
        let bytes = self.get(&self.url).await?;
        let index =
            template_catalog::parse_published_index(&bytes).map_err(|_| self.unreadable())?;
        let entry = template_catalog::find(&index, id)?;
        let never = || {
            RpcError::new(
                RpcErrorCode::NotFound,
                format!(
                    "The {id} template has no version {version}. Its latest is {}.",
                    entry.version
                ),
            )
            .with_hint(Hint::Next(format!(
                "use(\"{id}@{}\") for the latest, or use(\"{id}\") to follow it",
                entry.version
            )))
        };
        if version > entry.version {
            return Err(never());
        }
        let url = self.join(&format!("templates/{id}/{version}.json"))?;
        let bytes = self.fetch(&url).await?.ok_or_else(never)?;
        template_catalog::parse_version(&entry.id, version, &bytes)
            .map_err(|err| RpcError::new(RpcErrorCode::Unavailable, err.message))
    }

    fn join(&self, path: &str) -> Result<Url, RpcError> {
        self.url.join(path).map_err(|_| self.unreadable())
    }

    async fn get(&self, url: &Url) -> Result<Vec<u8>, RpcError> {
        self.fetch(url).await?.ok_or_else(|| self.unreachable())
    }

    async fn fetch(&self, url: &Url) -> Result<Option<Vec<u8>>, RpcError> {
        let response = self
            .client
            .get(url.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| self.unreachable())?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response
            .error_for_status()
            .map_err(|_| self.unreachable())?;
        Ok(Some(
            response
                .bytes()
                .await
                .map_err(|_| self.unreachable())?
                .to_vec(),
        ))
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
