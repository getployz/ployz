use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Tag {
    /// A Volume's first data, made by its first Create.
    New,
    /// Data that only a Restore lands.
    Restored,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry<S> {
    Ready,
    Restoring(S),
    Failed(S),
    Ended(End),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Cancelled,
    Trashed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Create {
    Make,
    Exists,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Refused {
    Ended,
    /// A restored birth gets data only from a Restore.
    Restored,
    /// The birth is restoring or failed, not Ready.
    NotReady,
}

/// The local data proven before creating a Volume, adopting it or starting its first Writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitialRoot {
    Missing,
    Unstamped,
    Matching,
}

/// Whether a Server about to mount a Volume with `root` waits for every other Server to say
/// what it holds. Data this Server already writes under the signed birth has no second
/// Writer to find: a Move fences its source before another Server writes, and a Restore
/// begins a new birth. Without it, a Server that is off could be the Writer.
#[must_use]
pub const fn needs_every_answer(root: InitialRoot) -> bool {
    match root {
        InitialRoot::Missing | InitialRoot::Unstamped => true,
        InitialRoot::Matching => false,
    }
}

/// Which Server a birth lets begin its first Writer, and from what local data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirstWriter {
    /// Fresh data may begin on this Server, from no root or its own.
    Fresh(ployz_core::MachineId),
    /// A Restore lands the data on this Server, which begins only from that copy.
    Restored(ployz_core::MachineId),
    /// This Server's data from before births becomes the Volume's.
    Adopts(ployz_core::MachineId),
    Nowhere,
}

impl FirstWriter {
    #[must_use]
    pub const fn of(birth: &ployz_core::VolumeBirth) -> Self {
        match (birth.first_on, birth.adopts) {
            (Some(id), None) if birth.restored => Self::Restored(id),
            (Some(id), None) => Self::Fresh(id),
            (None, Some(id)) => Self::Adopts(id),
            _ => Self::Nowhere,
        }
    }
}

/// Whether this Server may begin the first Writer of a birth that grants `grant`, from the
/// local data `root`. A fresh birth names where data may begin, a restored one where its
/// copy lands, and an adoption where it already exists.
#[must_use]
pub fn first_writer(
    grant: FirstWriter,
    here: ployz_core::MachineId,
    root: InitialRoot,
    forgotten: bool,
) -> bool {
    !forgotten
        && match grant {
            FirstWriter::Fresh(id) => id == here && root != InitialRoot::Unstamped,
            FirstWriter::Restored(id) => id == here && root == InitialRoot::Matching,
            FirstWriter::Adopts(id) => id == here && root != InitialRoot::Missing,
            FirstWriter::Nowhere => false,
        }
}

/// Whether a Create may make the root of a birth tagged `tag`.
///
/// # Errors
/// [`Refused::Ended`] once the ledger says it ended, [`Refused::Restored`] for a birth only
/// a Restore fills, [`Refused::NotReady`] while a Restore fills it.
pub const fn create<S>(entry: Option<&Entry<S>>, tag: Tag) -> Result<Create, Refused> {
    match (entry, tag) {
        (None, Tag::New) => Ok(Create::Make),
        (None, Tag::Restored) => Err(Refused::Restored),
        (Some(Entry::Ready), _) => Ok(Create::Exists),
        (Some(Entry::Restoring(_) | Entry::Failed(_)), _) => Err(Refused::NotReady),
        (Some(Entry::Ended(_)), _) => Err(Refused::Ended),
    }
}
