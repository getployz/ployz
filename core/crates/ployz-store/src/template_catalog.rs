//! The online template catalog's format: `index.json` lists each template's latest version,
//! and `templates/<id>/<version>.json` holds that version's [`TemplateSpec`], never changed
//! once published. A template with variants lists them, the default first: the default's spec
//! sits at that same path, so a reader from before variants installs it, and each other
//! variant's at `templates/<id>/<version>/<variant>.json`. A reader skips an entry it can't read or that requires a feature it doesn't
//! have, so one new or broken template never hides the rest. Fields a reader doesn't know are
//! ignored, so an optional addition reaches every release.

use std::num::NonZeroU32;

use ployz_core::{RpcError, ServiceTemplateId, TemplateVariantId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::error;
use crate::template::{
    TemplateFeature, TemplateKind, TemplateSpec, unsupported_features, validate_template_spec,
};

/// The catalog's `index.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateIndex {
    pub templates: Vec<TemplateIndexEntry>,
}

/// One template's latest version, with what a picker shows before fetching its spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateIndexEntry {
    #[ts(type = "string")]
    pub id: ServiceTemplateId,
    #[ts(type = "number")]
    pub version: NonZeroU32,
    /// The spec's `requires`, so a picker hides what it can't install without fetching it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateFeature>>")]
    pub requires: Vec<String>,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "TemplateKind::is_template")]
    #[ts(optional, as = "Option<TemplateKind>")]
    pub kind: TemplateKind,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_version: Option<String>,
    /// The icon's path, relative to `index.json`.
    pub icon: String,
    /// The builds a person picks from, the default first. Empty for a template with one spec.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateVariant>>")]
    pub variants: Vec<TemplateVariant>,
}

/// One variant of a template: a complete spec of its own, such as n8n's `queue`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TemplateVariant {
    #[ts(type = "string")]
    pub id: TemplateVariantId,
    pub name: String,
    /// One line on when to pick it.
    pub description: String,
    /// The variant spec's `requires`; the entry's own `requires` are the default's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<TemplateFeature>>")]
    pub requires: Vec<String>,
}

impl TemplateIndexEntry {
    /// The variant `requested`, or the default when none is: none for a template without
    /// variants.
    ///
    /// # Errors
    /// Returns `not_found` listing the variants there are when `requested` isn't one, or the
    /// template has none.
    pub fn variant(&self, requested: Option<&str>) -> Result<Option<&TemplateVariant>, RpcError> {
        let Some(requested) = requested else {
            return Ok(self.variants.first());
        };
        self.variants
            .iter()
            .find(|variant| variant.id.as_str() == requested)
            .map(Some)
            .ok_or_else(|| {
                if self.variants.is_empty() {
                    error::not_found(
                        format!("The {} template has no variants", self.id),
                        json!({ "template": self.id.as_str(), "variant": requested }),
                    )
                } else {
                    error::choices(
                        format!("The {} template has no {requested} variant", self.id),
                        requested,
                        self.variants.iter().map(|variant| variant.id.as_str()),
                    )
                }
            })
    }

    /// Where `variant`'s spec sits, relative to `index.json`: the version's own path for the
    /// default or a template without variants.
    #[must_use]
    pub fn spec_path(&self, variant: Option<&TemplateVariant>) -> String {
        match variant {
            Some(variant) if self.variants.first() != Some(variant) => {
                format!("templates/{}/{}/{}.json", self.id, self.version, variant.id)
            }
            _ => format!("templates/{}/{}.json", self.id, self.version),
        }
    }
}

/// The templates in `index.json` this release can install. An entry that doesn't parse, or
/// that requires a feature this release doesn't have, is left out.
///
/// # Errors
/// Returns `invalid_argument` when `bytes` is not an index at all.
pub fn parse_index(bytes: &[u8]) -> Result<TemplateIndex, RpcError> {
    let mut index = parse_published_index(bytes)?;
    index.templates = index
        .templates
        .into_iter()
        .filter_map(installable)
        .collect();
    Ok(index)
}

/// Every template in `index.json` that parses, whether or not this release can install its
/// latest version.
///
/// # Errors
/// Returns `invalid_argument` when `bytes` is not an index at all.
pub fn parse_published_index(bytes: &[u8]) -> Result<TemplateIndex, RpcError> {
    #[derive(Deserialize)]
    struct Raw {
        templates: Vec<Value>,
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(|err| {
        error::invalid(
            format!("The template catalog's index doesn't parse: {err}"),
            json!({}),
        )
    })?;
    let templates = raw
        .templates
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<TemplateIndexEntry>(entry).ok())
        .collect();
    Ok(TemplateIndex { templates })
}

/// `entry` with only the variants this release can install, or none when it can't install the
/// default, whose spec an older reader takes.
fn installable(mut entry: TemplateIndexEntry) -> Option<TemplateIndexEntry> {
    let supported = |requires: &[String]| unsupported_features(requires).is_empty();
    if !supported(&entry.requires)
        || entry
            .variants
            .first()
            .is_some_and(|default| !supported(&default.requires))
    {
        return None;
    }
    entry
        .variants
        .retain(|variant| supported(&variant.requires));
    Some(entry)
}

/// `variant`'s spec from the bytes at [`TemplateIndexEntry::spec_path`], checked to be the
/// version and variant the index names.
///
/// # Errors
/// Returns `invalid_argument` when the spec doesn't parse, isn't the entry's ID, version and
/// variant, or fails [`validate_template_spec`].
pub fn parse_spec(
    entry: &TemplateIndexEntry,
    variant: Option<&TemplateVariant>,
    bytes: &[u8],
) -> Result<TemplateSpec, RpcError> {
    let spec = parse_version(&entry.id, entry.version, bytes)?;
    let expected = variant.map(|variant| &variant.id);
    if spec.variant.as_ref() != expected {
        return Err(broken(
            &entry.id,
            entry.version,
            &format!(
                "its spec isn't the {} variant",
                expected.map_or("default", TemplateVariantId::as_str)
            ),
        ));
    }
    Ok(spec)
}

/// Version `version` of template `id` as `templates/<id>/<version>.json` holds it: that
/// version's default variant, whichever it was, or its only spec.
///
/// # Errors
/// Returns `invalid_argument` when the spec doesn't parse, isn't that ID and version, or fails
/// [`validate_template_spec`].
pub fn parse_version(
    id: &ServiceTemplateId,
    version: NonZeroU32,
    bytes: &[u8],
) -> Result<TemplateSpec, RpcError> {
    let spec: TemplateSpec =
        serde_json::from_slice(bytes).map_err(|err| broken(id, version, &err.to_string()))?;
    if spec.id.as_deref() != Some(id.as_str()) || spec.version != Some(version) {
        return Err(broken(
            id,
            version,
            &format!("its spec isn't version {version} of {id}"),
        ));
    }
    validate_template_spec(&spec).map_err(|err| broken(id, version, &err.message))?;
    Ok(spec)
}

fn broken(id: &ServiceTemplateId, version: NonZeroU32, why: &str) -> RpcError {
    error::invalid(
        format!("The catalog's {id} template can't be used: {why}"),
        json!({ "template": id.as_str(), "version": version }),
    )
}

/// The entry named `id`, or `not_found` listing the IDs there are.
///
/// # Errors
/// Returns `not_found` when the index has no template `id`.
pub fn find<'a>(index: &'a TemplateIndex, id: &str) -> Result<&'a TemplateIndexEntry, RpcError> {
    index
        .templates
        .iter()
        .find(|entry| entry.id.as_str() == id)
        .ok_or_else(|| {
            error::choices(
                format!("There is no {id} template"),
                id,
                index.templates.iter().map(|entry| entry.id.as_str()),
            )
        })
}
