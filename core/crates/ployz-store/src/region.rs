//! Regions. A Server's region is its `region` Machine Label, whose value is the region's
//! key, and placement reads only that label. A region's name is what people see: the
//! Organization keeps it here, and nothing that places reads it, so a rename restarts nothing.

use std::collections::BTreeMap;
use std::fmt;

use ployz_core::RpcError;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::Actor;
use crate::error;
use crate::storage::Tx;

const NAME_RULE: &str = ployz_core::Region::NAME_RULE;
const DERIVED_RULE: &str = "Use at least one letter a-z or digit.";

/// `value` in lowercase, when that is a region key.
///
/// # Errors
/// Returns `invalid_argument` saying what a key is.
pub fn region_key(value: impl Into<String>) -> Result<ployz_core::Region, RpcError> {
    ployz_core::Region::parse(value.into())
        .map_err(|_| error::invalid(ployz_core::Region::KEY_RULE, Value::Null))
}

/// A region key a request carries, refused with what a key is.
pub fn deserialize_key<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ployz_core::Region, D::Error> {
    region_key(String::deserialize(deserializer)?).map_err(D::Error::custom)
}

pub fn deserialize_optional_key<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ployz_core::Region>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|value| region_key(value).map_err(D::Error::custom))
        .transpose()
}

/// A name a region was given: one line of 1 to 40 characters, trimmed.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct RegionName(String);

impl RegionName {
    /// The key a new region with this name takes: its letters and digits in lowercase, each
    /// run of anything else one hyphen, with no hyphen at either end. A name's 40
    /// characters keep it within a key's 63.
    ///
    /// # Errors
    /// Returns `invalid_argument` when the name has no letter a-z or digit to make it from.
    pub fn key(&self) -> Result<ployz_core::Region, RpcError> {
        let mut key = String::new();
        for character in self.0.chars().map(|c| c.to_ascii_lowercase()) {
            if character.is_ascii_lowercase() || character.is_ascii_digit() {
                key.push(character);
            } else if !key.ends_with('-') {
                key.push('-');
            }
        }
        let key = key.trim_matches('-');
        if key.is_empty() {
            return Err(error::invalid(DERIVED_RULE, Value::Null));
        }
        region_key(key)
    }

    /// `value` trimmed, when that is a name.
    ///
    /// # Errors
    /// Returns `invalid_argument` saying what a name is.
    pub fn parse(value: impl Into<String>) -> Result<Self, RpcError> {
        let value = value.into();
        ployz_core::Region::display_name(&value)
            .map(|name| Self(name.to_owned()))
            .ok_or_else(|| error::invalid(NAME_RULE, Value::Null))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RegionName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TryFrom<String> for RegionName {
    type Error = RpcError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<RegionName> for String {
    fn from(value: RegionName) -> Self {
        value.0
    }
}

/// The name region `key` shows as: the one it was given, else `Default` for the default
/// region and the key itself for any other.
#[must_use]
pub(crate) fn shown(key: &ployz_core::Region, given: Option<&RegionName>) -> String {
    match given {
        Some(name) => name.to_string(),
        None if key.as_str() == ployz_core::Region::DEFAULT => "Default".to_owned(),
        None => key.to_string(),
    }
}

/// One region: its key, and the name it shows as.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[ts(rename = "NamedRegion")]
pub struct Region {
    #[serde(deserialize_with = "deserialize_key")]
    #[ts(as = "String")]
    pub key: ployz_core::Region,
    /// The name it was given, else its built-in one (see [`shown`]).
    pub name: String,
}

/// The regions a Server's label holds or a name was given to, by key. `labels` are the
/// Servers' `region` label values, in any case; one that is no key holds no region.
#[must_use]
pub(crate) fn regions<'a>(
    labels: impl IntoIterator<Item = &'a str>,
    given: &BTreeMap<ployz_core::Region, RegionName>,
) -> Vec<Region> {
    let mut keys: Vec<ployz_core::Region> = labels
        .into_iter()
        .filter_map(|label| region_key(label).ok())
        .chain(given.keys().cloned())
        .collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|key| Region {
            name: shown(&key, given.get(&key)),
            key,
        })
        .collect()
}

/// A region and the Servers in it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RegionServers<'a> {
    pub name: String,
    pub key: ployz_core::Region,
    pub servers: Vec<&'a str>,
}

/// Each region with the Servers in it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ServersByRegion<'a> {
    pub regions: Vec<RegionServers<'a>>,
}

/// Each of `regions` with the `servers` in it, given as each Server's name and its `region`
/// label's value in any case. A Server whose label is missing or no key is in default,
/// which is listed when one is.
#[must_use]
pub fn region_servers<'a>(
    mut regions: Vec<Region>,
    servers: &[(&'a str, Option<&str>)],
) -> ServersByRegion<'a> {
    let keyed = servers
        .iter()
        .map(|(server, label)| (*server, ployz_core::Region::labelled(*label)))
        .collect::<Vec<_>>();
    let default = ployz_core::Region::default();
    if keyed.iter().any(|(_, key)| *key == default)
        && !regions.iter().any(|region| region.key == default)
    {
        regions.push(Region {
            name: shown(&default, None),
            key: default,
        });
        regions.sort_by(|a, b| a.key.cmp(&b.key));
    }
    ServersByRegion {
        regions: regions
            .into_iter()
            .map(|region| RegionServers {
                servers: keyed
                    .iter()
                    .filter(|(_, key)| *key == region.key)
                    .map(|(server, _)| *server)
                    .collect(),
                name: region.name,
                key: region.key,
            })
            .collect(),
    }
}

/// The region of `known` that has the key `key` or shows `name`, in any case.
fn taken<'a>(
    known: &'a [Region],
    key: &ployz_core::Region,
    name: &RegionName,
) -> Option<&'a Region> {
    known
        .iter()
        .find(|region| region.key == *key)
        .or_else(|| known.iter().find(|region| shows(region, name)))
}

/// Whether `region` shows `name`, in any case.
fn shows(region: &Region, name: &RegionName) -> bool {
    region.name.to_lowercase() == name.as_str().to_lowercase()
}

fn already(region: &Region) -> RpcError {
    let existing = if region.name == region.key.as_str() {
        region.name.clone()
    } else {
        format!("{} ({})", region.name, region.key)
    };
    error::conflict(
        format!("Region {existing} already exists."),
        json!({ "region": region }),
    )
}

/// The key a new region named `name` takes among the `known` regions, refused when one of
/// them has that key or shows that name, in any case.
///
/// # Errors
/// Returns `invalid_argument` when `name` makes no key, or `conflict` naming the region
/// that has the key or the name.
pub(crate) fn new_region(
    name: &RegionName,
    known: &[Region],
) -> Result<ployz_core::Region, RpcError> {
    let key = name.key()?;
    match taken(known, &key, name) {
        Some(region) => Err(already(region)),
        None => Ok(key),
    }
}

/// Ask for the Organization's regions: each key in `labels` or with a name, and its name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RegionsQuery {
    /// The `region` label value of each Server the caller sees.
    #[serde(default)]
    pub labels: Vec<String>,
}

/// The Organization's regions, by key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RegionsView {
    pub regions: Vec<Region>,
}

/// Ask for the key a new region named `name` takes, refused when a known region already has
/// it in any case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct NewRegionQuery {
    pub name: RegionName,
    /// The `region` label value of each Server the caller sees.
    #[serde(default)]
    pub labels: Vec<String>,
}

/// The key a new region takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NewRegionView {
    #[serde(deserialize_with = "deserialize_key")]
    #[ts(as = "String")]
    pub key: ployz_core::Region,
}

/// Give a region a name. Its key stays, and so does every Server's label and every
/// Environment, so nothing restarts. Refused when another region shows the name in any
/// case, and, unless it makes a region, when no Server's label or name holds the key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct NameRegion {
    #[serde(deserialize_with = "deserialize_key")]
    #[ts(as = "String")]
    pub key: ployz_core::Region,
    pub name: RegionName,
    /// The `region` label value of each Server the caller sees: with the names given, the
    /// regions there are.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Whether this names the region an enrollment makes, which no Server is in yet. Its
    /// key must be the one `name` makes, and no region may have that key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub creates: bool,
}

pub(crate) fn view(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &RegionsQuery,
) -> Result<RegionsView, RpcError> {
    let given = given(tx, who)?;
    Ok(RegionsView {
        regions: regions(query.labels.iter().map(String::as_str), &given),
    })
}

pub(crate) fn new_view(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &NewRegionQuery,
) -> Result<NewRegionView, RpcError> {
    let known = regions(query.labels.iter().map(String::as_str), &given(tx, who)?);
    Ok(NewRegionView {
        key: new_region(&query.name, &known)?,
    })
}

pub(crate) fn name(tx: &mut dyn Tx, who: &Actor, named: &NameRegion) -> Result<Region, RpcError> {
    let given = given(tx, who)?;
    let known = regions(
        named
            .labels
            .iter()
            .map(String::as_str)
            .chain([ployz_core::Region::DEFAULT]),
        &given,
    );
    if named.creates {
        let already_named = known
            .iter()
            .any(|region| region.key == named.key && given.get(&region.key) == Some(&named.name));
        if !already_named && new_region(&named.name, &known)? != named.key {
            return Err(error::invalid(
                format!("A region named {} has another key.", named.name),
                Value::Null,
            ));
        }
    } else {
        if !known.iter().any(|region| region.key == named.key) {
            return Err(error::choices(
                format!("No region {}.", named.key),
                named.key.as_str(),
                known.iter().map(|region| region.key.as_str()),
            ));
        }
        if let Some(region) = known
            .iter()
            .find(|region| region.key != named.key && shows(region, &named.name))
        {
            return Err(already(region));
        }
    }
    tx.execute(
        "INSERT INTO config_region_name (organization_id, key, name) VALUES (?1, ?2, ?3) \
         ON CONFLICT (organization_id, key) DO UPDATE SET name = excluded.name",
        &[
            who.organization.as_str().into(),
            named.key.as_str().into(),
            named.name.as_str().into(),
        ],
    )?;
    Ok(Region {
        key: named.key.clone(),
        name: named.name.to_string(),
    })
}

fn given(
    tx: &mut dyn Tx,
    who: &Actor,
) -> Result<BTreeMap<ployz_core::Region, RegionName>, RpcError> {
    tx.query(
        "SELECT key, name FROM config_region_name WHERE organization_id = ?1",
        &[who.organization.as_str().into()],
    )?
    .iter()
    .map(|row| Ok((row.parse(0, "Region")?, row.parse(1, "Region name")?)))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> RegionName {
        RegionName::parse(text).unwrap()
    }

    fn key(text: &str) -> ployz_core::Region {
        region_key(text).unwrap()
    }

    #[test]
    fn a_region_key_is_lowercase_and_fits_the_label_grammar() {
        assert_eq!(key("FSN").as_str(), "fsn");
        assert_eq!(key("eu-west-1").as_str(), "eu-west-1");
        assert_eq!(key("eu_west.1").as_str(), "eu_west.1");
        for refused in ["", "eu west", "zürich", "fsn/1", "a:b"] {
            assert_eq!(
                region_key(refused).unwrap_err().message,
                ployz_core::Region::KEY_RULE,
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_region_name_is_one_trimmed_line_of_up_to_forty_characters() {
        assert_eq!(name("  Falkenstein ").as_str(), "Falkenstein");
        assert_eq!(name(&"é".repeat(40)).as_str().chars().count(), 40);
        for refused in ["", "   ", "Falk\nenstein", &"a".repeat(41)] {
            assert_eq!(
                RegionName::parse(refused).unwrap_err().message,
                NAME_RULE,
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_region_without_a_name_shows_default_or_its_key() {
        assert_eq!(shown(&ployz_core::Region::default(), None), "Default");
        assert_eq!(shown(&key("syd"), None), "syd");
        assert_eq!(
            shown(&ployz_core::Region::default(), Some(&name("Falkenstein"))),
            "Falkenstein"
        );
    }

    #[test]
    fn a_new_regions_key_comes_from_its_name() {
        let derived = |text: &str| name(text).key().map(String::from);
        assert_eq!(derived("Sydney").unwrap(), "sydney");
        assert_eq!(derived("US East (Ohio)").unwrap(), "us-east-ohio");
        assert_eq!(derived("--Zürich 2--").unwrap(), "z-rich-2");
        assert_eq!(derived("fra1").unwrap(), "fra1");
        assert_eq!(
            derived(&"Ab-".repeat(13)).unwrap(),
            format!("{}ab", "ab-".repeat(12))
        );
        assert_eq!(name("東京").key().unwrap_err().message, DERIVED_RULE);
    }

    #[test]
    fn regions_are_the_servers_keys_and_the_named_ones_in_lowercase() {
        let given = BTreeMap::from([
            (ployz_core::Region::default(), name("Falkenstein")),
            (key("lhr"), name("London")),
        ]);
        assert_eq!(
            regions(["SYD", "default", "syd", "eu west"], &given),
            [
                Region {
                    key: ployz_core::Region::default(),
                    name: "Falkenstein".into()
                },
                Region {
                    key: key("lhr"),
                    name: "London".into()
                },
                Region {
                    key: key("syd"),
                    name: "syd".into()
                },
            ]
        );
    }

    #[test]
    fn a_region_lists_its_servers_whatever_case_their_label_is_in() {
        let servers = [
            ("web-1", Some("SYD")),
            ("web-2", Some("default")),
            ("db-1", Some("syd")),
            ("old-1", None),
            ("odd-1", Some("eu west")),
        ];
        let listed = region_servers(
            regions(
                servers.iter().filter_map(|(_, label)| *label),
                &BTreeMap::new(),
            ),
            &servers,
        );
        assert_eq!(
            listed
                .regions
                .iter()
                .map(|region| (region.key.as_str(), region.servers.clone()))
                .collect::<Vec<_>>(),
            [
                ("default", vec!["web-2", "old-1", "odd-1"]),
                ("syd", vec!["web-1", "db-1"])
            ]
        );
    }

    #[test]
    fn a_new_region_whose_key_exists_in_another_case_is_refused_naming_it() {
        let known = regions(["FSN"], &BTreeMap::new());
        let refused = new_region(&name("fsn!"), &known).unwrap_err();
        assert_eq!(refused.code, ployz_core::RpcErrorCode::Conflict);
        assert_eq!(refused.message, "Region fsn already exists.");

        let named = regions(
            ["fsn"],
            &BTreeMap::from([(key("fsn"), name("Falkenstein"))]),
        );
        assert_eq!(
            new_region(&name("FSN"), &named).unwrap_err().message,
            "Region Falkenstein (fsn) already exists."
        );
        assert_eq!(new_region(&name("Sydney"), &named).unwrap(), key("sydney"));
    }

    #[test]
    fn a_new_region_named_like_an_existing_one_is_refused_naming_it() {
        let known = regions(
            ["sydney", "default"],
            &BTreeMap::from([(key("sydney"), name("Sydney"))]),
        );
        assert_eq!(
            new_region(&name("Sydney"), &known).unwrap_err().message,
            "Region Sydney (sydney) already exists."
        );
        assert_eq!(
            new_region(&name("Default"), &known).unwrap_err().message,
            "Region Default (default) already exists."
        );
    }

    #[test]
    fn a_new_region_named_like_one_that_shows_that_name_is_refused_in_any_case() {
        let known = regions(
            ["syd", "default"],
            &BTreeMap::from([(key("syd"), name("Sydney"))]),
        );
        assert_eq!(
            new_region(&name("sydney"), &known).unwrap_err().message,
            "Region Sydney (syd) already exists."
        );
        assert_eq!(
            new_region(&name("DEFAULT"), &known).unwrap_err().message,
            "Region Default (default) already exists."
        );
        assert_eq!(
            new_region(&name("Sydney 2"), &known).unwrap(),
            key("sydney-2")
        );
    }
}
