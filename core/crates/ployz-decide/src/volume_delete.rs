#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Designated<I> {
    Absent,
    Unreadable,
    Copy(I),
}

impl<I> Designated<I> {
    pub const fn as_ref(&self) -> Designated<&I> {
        match self {
            Self::Absent => Designated::Absent,
            Self::Unreadable => Designated::Unreadable,
            Self::Copy(copy) => Designated::Copy(copy),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeDelete {
    Gone,
    Changed,
    Unreadable,
    Delete,
}

#[must_use]
pub fn volume_delete<I: PartialEq>(expected: &I, found: Designated<&I>) -> VolumeDelete {
    match found {
        Designated::Absent => VolumeDelete::Gone,
        Designated::Unreadable => VolumeDelete::Unreadable,
        Designated::Copy(found) if found == expected => VolumeDelete::Delete,
        Designated::Copy(_) => VolumeDelete::Changed,
    }
}
