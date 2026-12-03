//! Whether a Machine deletes the Docker Volume a delete names by its copy
//! (ployzd `LocalMachine::remove_volume_exact`, model `ployz-verify` `volume_delete`).

/// What a delete that names its copy does with what the name designates now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeDelete {
    /// No Volume has the name: it is already gone.
    Gone,
    /// The name designates another copy, or one whose copy this Machine can't tell, so
    /// the delete keeps it.
    Changed,
    /// The name still designates the copy the delete names.
    Delete,
}

/// `found` is `None` when no Volume has the name, and `Some(None)` when one has it but
/// this Machine can't read which copy it is.
#[must_use]
pub fn volume_delete<I: PartialEq>(expected: &I, found: Option<Option<&I>>) -> VolumeDelete {
    match found {
        None => VolumeDelete::Gone,
        Some(Some(found)) if found == expected => VolumeDelete::Delete,
        Some(_) => VolumeDelete::Changed,
    }
}
