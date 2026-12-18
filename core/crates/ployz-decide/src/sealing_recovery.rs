//! Whether a Machine keeps a Sealing Key it opened. Recover from a backup, a recovery
//! hand-off and Install all keep a key only as [`keep`] decides, so none of them can found,
//! replace or rename the Cluster.

use ployz_core::SealingPublicKey;

/// What `<data_dir>/sealing.key` holds when the key is about to be kept.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum KeyFile {
    /// Exactly 32 bytes, read as this key.
    Held(SealingPublicKey),
    Absent,
    /// A file that is not 32 bytes, so it holds no key.
    Unusable,
}

/// What to do with a Sealing Key this Machine opened.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Keep {
    /// The key file already holds it.
    Held,
    /// No key file, or one that holds no key: write it.
    Write,
}

/// Why an opened Sealing Key may not be kept.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Conflict {
    /// This Machine enrolled under no Cluster Sealing key, so nothing names the key to keep.
    NoCluster,
    /// The opened key is not the Cluster's, named here.
    NotCluster(SealingPublicKey),
    /// The key file holds this other key, which is never overwritten.
    HeldAnother(SealingPublicKey),
}

/// Whether this Machine keeps `opened`, given the Cluster key it enrolled under and its key
/// file: only the Cluster's own key, and never over another key.
///
/// # Errors
/// Returns the [`Conflict`] that refuses it.
pub fn keep(
    cluster: Option<SealingPublicKey>,
    file: KeyFile,
    opened: SealingPublicKey,
) -> Result<Keep, Conflict> {
    let cluster = cluster.ok_or(Conflict::NoCluster)?;
    if opened != cluster {
        return Err(Conflict::NotCluster(cluster));
    }
    match file {
        KeyFile::Held(held) if held == opened => Ok(Keep::Held),
        KeyFile::Held(held) => Err(Conflict::HeldAnother(held)),
        KeyFile::Absent | KeyFile::Unusable => Ok(Keep::Write),
    }
}
