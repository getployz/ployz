//! The exclusive handoff of a parked copy: who may make a slot the Writer, and when the
//! Machine that parked a point gives it to one other Machine for good.
//!
//! A slot this Machine wrote, whose own marks name its newest snapshot (the cut's or the
//! departure's), becomes the Writer again on its own word, unless it handed that point
//! away. A slot that pulled its point becomes the Writer only once the Machine it pulled
//! from answers that it handed that point to this Machine. That source records the
//! recipient before it answers and never writes the point again, so a lost answer, a
//! retry, a competing recipient and a late resume all leave one Writer. No absence counts
//! as permission: a source that is silent, removed or forgotten keeps the slot a Mirror.

use std::{fmt, str::FromStr};

use ployz_core::{MachineId, ManagementAddress, SnapshotGuid};

/// `<guid>:<MachineId>`: the point a parked copy handed away, and the Machine it went to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Handed {
    pub at: SnapshotGuid,
    pub to: MachineId,
}

impl fmt::Display for Handed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.at, self.to)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct UnreadableHanded(String);

impl fmt::Display for UnreadableHanded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is not a handoff: expected <snapshot guid>:<machine id>",
            self.0
        )
    }
}

impl std::error::Error for UnreadableHanded {}

impl FromStr for Handed {
    type Err = UnreadableHanded;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let unreadable = || UnreadableHanded(value.to_owned());
        let (at, to) = value.split_once(':').ok_or_else(unreadable)?;
        let guid: u64 = at.parse().map_err(|_| unreadable())?;
        // Only the bytes `Display` writes: no sign, no leading zero.
        if guid.to_string() != at {
            return Err(unreadable());
        }
        let to = MachineId::parse(to).map_err(|_| unreadable())?;
        Ok(Self {
            at: SnapshotGuid::new(guid),
            to,
        })
    }
}

/// The source's copy as its plugin reads it under its lock, at the moment it answers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HandoffFacts {
    pub root: bool,
    pub receiving: bool,
    /// A Container here mounts the Volume expecting data of another origin.
    pub foreign: bool,
    /// The slot's newest snapshot; `None` without a slot or with an empty one.
    pub newest: Option<SnapshotGuid>,
    /// The slot's cut or departure mark names `newest`. The absence of a pull mark is not
    /// this: a receive that stopped before its mark leaves a slot this Machine never wrote.
    pub own: bool,
    pub handed: Option<Handed>,
}

/// Why a source refuses a handoff, or why a slot does not become the Writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffRefusal {
    /// The source holds a root, so it writes or may write again.
    Writer,
    Busy,
    Foreign,
    NoCopy,
    /// The source's slot is at another point than the one asked for.
    Moved,
    /// The source's slot holds a point it did not write.
    NotOwn,
    HandedTo(MachineId),
    /// The slot neither wrote its point nor knows where it pulled it from.
    NoSource,
}

/// The source's answer to `to` asking for `at`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffAnswer {
    /// Write this mark, then answer granted. Nothing is answered before it is durable.
    Record(Handed),
    /// The mark already names `to` at `at`: a retry, answered again.
    Granted,
    Refuse(HandoffRefusal),
}

/// Whether the source hands `at` to `to`. The plugin authenticates `to` as the asking
/// peer's Machine, never as an address.
#[must_use]
pub fn handoff(facts: &HandoffFacts, at: SnapshotGuid, to: MachineId) -> HandoffAnswer {
    use HandoffRefusal::{Busy, Foreign, HandedTo, Moved, NoCopy, NotOwn, Writer};
    let refusal = if facts.foreign {
        Some(Foreign)
    } else if facts.root {
        Some(Writer)
    } else if facts.receiving {
        Some(Busy)
    } else {
        match facts.newest {
            None => Some(NoCopy),
            Some(newest) if newest != at => Some(Moved),
            Some(_) if !facts.own => Some(NotOwn),
            Some(_) => None,
        }
    };
    if let Some(refusal) = refusal {
        return HandoffAnswer::Refuse(refusal);
    }
    let wanted = Handed { at, to };
    match facts.handed {
        Some(handed) if handed == wanted => HandoffAnswer::Granted,
        Some(handed) if handed.at == at => HandoffAnswer::Refuse(HandedTo(handed.to)),
        Some(_) | None => HandoffAnswer::Record(wanted),
    }
}

/// What a slot at `at` needs before it becomes the Writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromoteGate {
    Own,
    /// Promote only on a granted answer from this source for `at`, asked under the
    /// plugin's lock with the slot still at `at` once it answers.
    Ask {
        from: ManagementAddress,
    },
    Refuse(HandoffRefusal),
}

/// The gate a slot at `at` passes to become the Writer. `own` and `handed` are read as in
/// [`HandoffFacts`]; `pulled_from` is the source a completed pull recorded on the slot.
#[must_use]
pub fn promote_gate(
    at: SnapshotGuid,
    own: bool,
    handed: Option<&Handed>,
    pulled_from: Option<ManagementAddress>,
) -> PromoteGate {
    match (handed, pulled_from) {
        (Some(handed), _) if handed.at == at => {
            PromoteGate::Refuse(HandoffRefusal::HandedTo(handed.to))
        }
        _ if own => PromoteGate::Own,
        (_, Some(from)) => PromoteGate::Ask { from },
        (_, None) => PromoteGate::Refuse(HandoffRefusal::NoSource),
    }
}

/// A root a departure is about to freeze, read under the plugin's lock before its snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrozenRoot {
    pub readonly: bool,
    /// `ployz:cut` is set: this Machine's own cut made the root read-only.
    pub cut: bool,
    /// `ployz:promote` is set: a promote or landing this Machine admitted, not yet registered.
    pub unregistered: bool,
}

/// Whether a departure's snapshot of `root` is a point this Machine made, which its own
/// marks may then name. A writable root is its writer's. A read-only one is only while a
/// cut or a promote of this Machine holds it so. A Baton pass or Retire leaves a registered
/// root read-only with neither mark, its point gone to the Baton's holder, so its departure
/// keeps the bytes and claims nothing.
#[must_use]
pub const fn departure_owns(root: FrozenRoot) -> bool {
    !root.readonly || root.cut || root.unregistered
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use super::*;

    const AT: SnapshotGuid = SnapshotGuid::new(7);

    fn machine(byte: char) -> MachineId {
        MachineId::parse(byte.to_string().repeat(32)).unwrap()
    }

    fn parked() -> HandoffFacts {
        HandoffFacts {
            root: false,
            receiving: false,
            foreign: false,
            newest: Some(AT),
            own: true,
            handed: None,
        }
    }

    #[test]
    fn a_source_hands_its_own_point_to_one_machine_for_good() {
        let b = machine('b');
        let handed_b = Some(Handed { at: AT, to: b });
        let handed_before = Some(Handed {
            at: SnapshotGuid::new(6),
            to: machine('c'),
        });
        let cases = [
            (parked(), HandoffAnswer::Record(Handed { at: AT, to: b })),
            (
                HandoffFacts {
                    handed: handed_before,
                    ..parked()
                },
                HandoffAnswer::Record(Handed { at: AT, to: b }),
            ),
            // A retry after the answer was lost.
            (
                HandoffFacts {
                    handed: handed_b,
                    ..parked()
                },
                HandoffAnswer::Granted,
            ),
            (
                HandoffFacts {
                    foreign: true,
                    root: true,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::Foreign),
            ),
            // A source that resumed first never hands the point it now writes on.
            (
                HandoffFacts {
                    root: true,
                    receiving: true,
                    newest: None,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::Writer),
            ),
            (
                HandoffFacts {
                    receiving: true,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::Busy),
            ),
            (
                HandoffFacts {
                    newest: None,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::NoCopy),
            ),
            (
                HandoffFacts {
                    newest: Some(SnapshotGuid::new(8)),
                    handed: handed_b,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::Moved),
            ),
            // A slot with no cut or departure mark on its newest point holds a point some
            // other Machine wrote, whatever else is missing from it.
            (
                HandoffFacts {
                    own: false,
                    ..parked()
                },
                HandoffAnswer::Refuse(HandoffRefusal::NotOwn),
            ),
        ];
        for (facts, answer) in cases {
            assert_eq!(handoff(&facts, AT, b), answer, "{facts:?}");
        }
        let third = handoff(
            &HandoffFacts {
                handed: handed_b,
                ..parked()
            },
            AT,
            machine('c'),
        );
        assert_eq!(third, HandoffAnswer::Refuse(HandoffRefusal::HandedTo(b)));
    }

    #[test]
    fn a_slot_becomes_the_writer_only_on_its_own_unhanded_point_or_its_sources_grant() {
        let from = ManagementAddress(Ipv6Addr::LOCALHOST);
        let b = machine('b');
        let handed = Handed { at: AT, to: b };
        let before = Handed {
            at: SnapshotGuid::new(6),
            to: b,
        };
        let cases = [
            (true, None, None, PromoteGate::Own),
            (true, Some(&before), Some(from), PromoteGate::Own),
            (
                true,
                Some(&handed),
                Some(from),
                PromoteGate::Refuse(HandoffRefusal::HandedTo(b)),
            ),
            (false, None, Some(from), PromoteGate::Ask { from }),
            (false, Some(&before), Some(from), PromoteGate::Ask { from }),
            (
                false,
                None,
                None,
                PromoteGate::Refuse(HandoffRefusal::NoSource),
            ),
        ];
        for (own, handed, pulled_from, gate) in cases {
            assert_eq!(
                promote_gate(AT, own, handed, pulled_from),
                gate,
                "own {own} handed {handed:?} from {pulled_from:?}"
            );
        }
    }

    #[test]
    fn a_handoff_mark_keeps_its_bytes() {
        let handed = Handed {
            at: SnapshotGuid::new(18_446_744_073_709_551_615),
            to: machine('a'),
        };
        let text = "18446744073709551615:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(handed.to_string(), text);
        assert_eq!(text.parse::<Handed>(), Ok(handed));
        for unreadable in [
            "",
            "7",
            ":aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "07:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "+7:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "7:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "7:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:b",
            "7:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "-1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(unreadable.parse::<Handed>().is_err(), "{unreadable:?}");
        }
    }
}
