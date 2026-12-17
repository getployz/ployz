//! Which installed pair is held under which name and round. Only the coordinator writes it,
//! and it holds no key material: a pair is read back and checked again before use.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use ployz_core::CertificateHost;
use serde::{Deserialize, Serialize};

use super::plan::Kept;
use crate::filesystem::atomic_write;

const FILE: &str = "held.json";

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Index {
    /// Per name, each installed pair by its tag.
    names: BTreeMap<CertificateHost, BTreeMap<String, Kept>>,
}

impl Index {
    pub(crate) fn path(dir: &Path) -> PathBuf {
        dir.join(FILE)
    }

    /// The index, empty when none was written. One that does not parse is an error, so a
    /// damaged file never reads as "nothing held" and lets the pairs be pruned.
    pub(crate) fn load(dir: &Path) -> io::Result<Self> {
        match fs::read(Self::path(dir)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        atomic_write(&Self::path(dir), &serde_json::to_vec(self)?, 0o600)
    }

    pub(crate) fn insert(&mut self, name: CertificateHost, tag: String, kept: Kept) {
        self.names.entry(name).or_default().insert(tag, kept);
    }

    pub(crate) fn held(&self, name: &CertificateHost) -> impl Iterator<Item = (&Kept, &str)> {
        self.names
            .get(name)
            .into_iter()
            .flatten()
            .map(|(tag, kept)| (kept, tag.as_str()))
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &CertificateHost> {
        self.names.keys()
    }

    pub(crate) fn tags(&self) -> impl Iterator<Item = &str> {
        self.names
            .values()
            .flat_map(BTreeMap::keys)
            .map(String::as_str)
    }

    /// Drop every pair `keep` refuses. Whether anything was dropped.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&CertificateHost, &Kept) -> bool) -> bool {
        let before = self.clone();
        for (name, pairs) in &mut self.names {
            pairs.retain(|_, kept| keep(name, kept));
        }
        self.names.retain(|_, pairs| !pairs.is_empty());
        *self != before
    }

    pub(crate) fn remove(&mut self, name: &CertificateHost, tag: &str) {
        if let Some(pairs) = self.names.get_mut(name) {
            pairs.remove(tag);
            if pairs.is_empty() {
                self.names.remove(name);
            }
        }
    }
}
