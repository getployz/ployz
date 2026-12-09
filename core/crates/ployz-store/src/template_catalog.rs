//! The online template catalog's format: `index.json` lists each template's latest version,
//! and `templates/<id>/<version>.json` holds that version's [`TemplateSpec`], never changed
//! once published. A reader skips an entry it can't read or that requires a feature it doesn't
//! have, so one new or broken template never hides the rest. Fields a reader doesn't know are
//! ignored, so an optional addition reaches every release.

use std::num::NonZeroU32;

use ployz_core::{RpcError, ServiceTemplateId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::error;
use crate::template::{
    TemplateFeature, TemplateSpec, unsupported_features, validate_template_spec,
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
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_version: Option<String>,
    /// The icon's path, relative to `index.json`.
    pub icon: String,
}

impl TemplateIndexEntry {
    /// Where this version's spec sits, relative to `index.json`.
    #[must_use]
    pub fn spec_path(&self) -> String {
        format!("templates/{}/{}.json", self.id, self.version)
    }
}

/// The templates in `index.json` this release can install. An entry that doesn't parse, or
/// that requires a feature this release doesn't have, is left out.
///
/// # Errors
/// Returns `invalid_argument` when `bytes` is not an index at all.
pub fn parse_index(bytes: &[u8]) -> Result<TemplateIndex, RpcError> {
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
        .filter(|entry| unsupported_features(&entry.requires).is_empty())
        .collect();
    Ok(TemplateIndex { templates })
}

/// `entry`'s spec from the bytes at [`TemplateIndexEntry::spec_path`], checked to be the
/// version the index names.
///
/// # Errors
/// Returns `invalid_argument` when the spec doesn't parse, isn't the entry's ID and version,
/// or fails [`validate_template_spec`].
pub fn parse_spec(entry: &TemplateIndexEntry, bytes: &[u8]) -> Result<TemplateSpec, RpcError> {
    let broken = |why: String| {
        error::invalid(
            format!("The catalog's {} template can't be used: {why}", entry.id),
            json!({ "template": entry.id.as_str(), "version": entry.version }),
        )
    };
    let spec: TemplateSpec =
        serde_json::from_slice(bytes).map_err(|err| broken(err.to_string()))?;
    if spec.id.as_deref() != Some(entry.id.as_str()) || spec.version != Some(entry.version) {
        return Err(broken(format!(
            "its spec isn't version {} of {}",
            entry.version, entry.id
        )));
    }
    validate_template_spec(&spec).map_err(|err| broken(err.message))?;
    Ok(spec)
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
