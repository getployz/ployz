//! Which snapshots a Server takes of each Volume, and which it lets go. A snapshot's name is
//! `<kind>-<key>`: ZFS refuses a second snapshot of the same name, so a resend answers the
//! one already taken. Order is ZFS's creation order, never a time in a name.
//!
//! Nothing here ever lets go of a Volume's newest snapshot, a held one, a point a Baton
//! record names, a Manual one, or one another part of Ployz named.

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    /// The Volume loop's, once an hour, when the Volume was written since its newest.
    Hourly,
    /// Every pass of a Baton that fixes a new point: the snapshot before a deploy starts.
    Pass,
    /// Asked for by a Service before its new Containers start in a Deploy.
    Asked,
    Manual,
    Backup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pressure {
    Calm,
    /// The Volume's snapshots take more than half of its bound.
    Volume,
    /// The Pool is more than 85% used.
    Pool,
    /// The Pool is more than 95% used.
    Full,
}

const KINDS: [Kind; 5] = [
    Kind::Hourly,
    Kind::Pass,
    Kind::Asked,
    Kind::Manual,
    Kind::Backup,
];

impl Kind {
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Hourly => "hourly",
            Self::Pass => "pass",
            Self::Asked => "asked",
            Self::Manual => "manual",
            Self::Backup => "backup",
        }
    }

    /// How many of the kind a Volume keeps when nothing presses; `None` keeps each one
    /// until a person deletes it. A preview's Volume takes no Hourly or Asked ones, and
    /// keeps 3 passes.
    #[must_use]
    pub const fn kept(self, preview: bool) -> Option<usize> {
        match (self, preview) {
            (Self::Hourly, false) => Some(24),
            (Self::Pass | Self::Asked, false) => Some(10),
            (Self::Pass, true) => Some(3),
            (Self::Hourly | Self::Asked | Self::Backup, true) => Some(0),
            (Self::Backup, false) => Some(1),
            (Self::Manual, _) => None,
        }
    }

    /// The kind `name` was taken as, `None` for a name another part of Ployz gave.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        let (prefix, key) = name.split_once('-')?;
        KINDS
            .into_iter()
            .find(|kind| kind.prefix() == prefix && valid_key(key))
    }

    const fn room_rank(self) -> Option<u8> {
        match self {
            Self::Hourly | Self::Backup => Some(0),
            Self::Pass => Some(1),
            Self::Asked => Some(2),
            Self::Manual => None,
        }
    }
}

/// `<kind>-<key>`, `None` for a key ZFS wouldn't take in a snapshot name: 1 to 200 ASCII
/// letters, digits, `-`, `_`, `.` or `:`.
#[must_use]
pub fn name(kind: Kind, key: &str) -> Option<String> {
    valid_key(key).then(|| format!("{}-{key}", kind.prefix()))
}

fn valid_key(key: &str) -> bool {
    (1..=200).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

/// Whether a snapshot of `kind` is taken under `pressure`. A full Pool takes only a pass:
/// a pass that can't snapshot fails, and the deploy with it.
#[must_use]
pub const fn takes(kind: Kind, pressure: Pressure, preview: bool) -> bool {
    let wanted = !matches!(kind.kept(preview), Some(0));
    wanted && (matches!(kind, Kind::Pass) || !matches!(pressure, Pressure::Full))
}

#[must_use]
pub const fn pool_pressure(used: u64, size: u64) -> Pressure {
    let used = used as u128 * 100;
    let size = size as u128;
    if used > size * 95 {
        Pressure::Full
    } else if used > size * 85 {
        Pressure::Pool
    } else {
        Pressure::Calm
    }
}

/// Whether a Volume's snapshots, `snapshot_bytes` of them, take more than half of its
/// `bound`. A Volume without a bound is never over.
#[must_use]
pub const fn volume_over(snapshot_bytes: u64, bound: Option<u64>) -> bool {
    match bound {
        Some(bound) => snapshot_bytes as u128 * 2 > bound as u128,
        None => false,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listed<P> {
    /// The part after `@`.
    pub name: String,
    pub point: P,
    /// ZFS holds it: a send, a backup base or a restore's source reads it.
    pub held: bool,
}

/// The snapshots a Volume lets go, each list oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Prune {
    pub now: Vec<String>,
    /// Destroyed one at a time, in order, while the Volume's snapshots still take more
    /// than half of its bound.
    pub for_room: Vec<String>,
}

/// Which of `listed`, a Volume's snapshots newest first, it lets go under `pressure`.
/// `keep` names the points a Baton record holds. Under a pressed Pool every snapshot
/// that may go goes now; over half its bound, the Volume lets its Hourly ones go first,
/// then its passes, then those asked for.
#[must_use]
pub fn prune<P: PartialEq>(
    listed: &[Listed<P>],
    keep: &[P],
    pressure: Pressure,
    preview: bool,
) -> Prune {
    let maygo = |index: usize, snapshot: &Listed<P>| {
        index > 0
            && !snapshot.held
            && !keep.contains(&snapshot.point)
            && Kind::of(&snapshot.name).is_some_and(|kind| kind.kept(preview).is_some())
    };
    let mut seen = std::collections::HashMap::<Kind, usize>::new();
    let mut now = Vec::new();
    let mut rest = Vec::new();
    for (index, snapshot) in listed.iter().enumerate() {
        let Some(kind) = Kind::of(&snapshot.name) else {
            continue;
        };
        let count = seen.entry(kind).or_default();
        *count += 1;
        let count = *count;
        if !maygo(index, snapshot) {
            continue;
        }
        let beyond = kind.kept(preview).is_some_and(|kept| count > kept);
        if beyond || matches!(pressure, Pressure::Pool | Pressure::Full) {
            now.push(snapshot.name.clone());
        } else if let Some(rank) = kind.room_rank() {
            rest.push((rank, index, snapshot.name.clone()));
        }
    }
    now.reverse();
    let for_room = if pressure == Pressure::Volume {
        rest.sort_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
        rest.into_iter().map(|(_, _, name)| name).collect()
    } else {
        Vec::new()
    };
    Prune { now, for_room }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackupKeeper<'a> {
    NotWrittenHere { absent_last_pass: bool },
    Unread,
    Keeps(&'a [String]),
}

#[must_use]
pub fn backup_released<'a, P>(listed: &'a [Listed<P>], keeper: BackupKeeper<'_>) -> Vec<&'a str> {
    let keep: &[String] = match keeper {
        BackupKeeper::Unread
        | BackupKeeper::NotWrittenHere {
            absent_last_pass: false,
        } => return Vec::new(),
        BackupKeeper::NotWrittenHere {
            absent_last_pass: true,
        } => &[],
        BackupKeeper::Keeps(keep) => keep,
    };
    listed
        .iter()
        .filter(|snapshot| {
            snapshot.held
                && Kind::of(&snapshot.name) == Some(Kind::Backup)
                && !keep.contains(&snapshot.name)
        })
        .map(|snapshot| snapshot.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_hold_stays_only_while_a_volume_written_here_names_it() {
        let held: Vec<Listed<usize>> = ["backup-7", "backup-4", "hourly-2026120814", "backup-0"]
            .into_iter()
            .enumerate()
            .map(|(point, name)| Listed {
                name: name.to_owned(),
                point,
                held: true,
            })
            .collect();
        let listed = ["backup-0".to_owned(), "backup-7".to_owned()];
        for (keeper, released) in [
            (BackupKeeper::Keeps(&listed), vec!["backup-4"]),
            (
                BackupKeeper::NotWrittenHere {
                    absent_last_pass: true,
                },
                vec!["backup-7", "backup-4", "backup-0"],
            ),
            (
                BackupKeeper::NotWrittenHere {
                    absent_last_pass: false,
                },
                vec![],
            ),
            (BackupKeeper::Unread, vec![]),
        ] {
            assert_eq!(backup_released(&held, keeper), released, "{keeper:?}");
        }
    }

    fn listed(names: &[&str]) -> Vec<Listed<usize>> {
        names
            .iter()
            .enumerate()
            .map(|(point, name)| Listed {
                name: (*name).to_owned(),
                point,
                held: false,
            })
            .collect()
    }

    #[test]
    fn a_calm_volume_keeps_each_kinds_newest_count_and_every_manual_one() {
        let mut names: Vec<String> = (0..30).map(|hour| format!("hourly-{hour}")).collect();
        names.extend((0..12).map(|n| format!("pass-ab-{n}")));
        names.push("manual-x".into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let prune = prune(&listed(&names), &[], Pressure::Calm, false);
        assert_eq!(
            prune.now,
            [
                "pass-ab-11",
                "pass-ab-10",
                "hourly-29",
                "hourly-28",
                "hourly-27",
                "hourly-26",
                "hourly-25",
                "hourly-24"
            ]
        );
        assert!(prune.for_room.is_empty());
    }

    #[test]
    fn nothing_lets_go_of_the_newest_a_held_one_a_batons_point_or_another_parts_snapshot() {
        let mut snapshots = listed(&["hourly-1", "hourly-2", "pass-ab-1", "w-3-1", "manual-a"]);
        if let Some(held) = snapshots.get_mut(1) {
            held.held = true;
        }
        let prune = prune(&snapshots, &[2], Pressure::Full, false);
        assert!(prune.now.is_empty(), "{prune:?}");
    }

    #[test]
    fn a_volume_over_half_its_bound_lets_hourly_go_first_then_passes_then_asked() {
        let snapshots = listed(&[
            "pass-ab-3",
            "asked-d1-web",
            "hourly-5",
            "pass-ab-2",
            "hourly-4",
            "asked-d0-web",
        ]);
        let prune = prune(&snapshots, &[], Pressure::Volume, false);
        assert!(prune.now.is_empty());
        assert_eq!(
            prune.for_room,
            [
                "hourly-4",
                "hourly-5",
                "pass-ab-2",
                "asked-d0-web",
                "asked-d1-web"
            ]
        );
    }

    #[test]
    fn a_full_pool_takes_only_passes() {
        assert!(takes(Kind::Pass, Pressure::Full, false));
        assert!(!takes(Kind::Hourly, Pressure::Full, false));
        assert!(!takes(Kind::Manual, Pressure::Full, false));
        assert!(takes(Kind::Hourly, Pressure::Pool, false));
        assert!(!takes(Kind::Hourly, Pressure::Calm, true));
    }
}
