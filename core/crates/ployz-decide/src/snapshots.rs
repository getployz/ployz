//! Which snapshots a Server takes of each Volume, and which it lets go. A snapshot's name is
//! `<kind>-<key>`: ZFS refuses a second snapshot of the same name, so a resend answers the
//! one already taken. Order is ZFS's creation order, never a time in a name.
//!
//! Nothing here ever lets go of a held restore point, a point a Baton record names, or one
//! Ployz didn't name. A pressed Pool lets go in the order of [`Loss`], so one a person took
//! goes only once nothing else on the Server may.

use ployz_core::SnapshotName;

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

/// How long an Asked snapshot outlives its count, and a size limit the shrink that lowered it.
pub const RECENT_SECONDS: i64 = 7 * 24 * 60 * 60;

/// A time ahead of `now` is recent: the clock went back since.
const fn recent(at: i64, now: i64) -> bool {
    now.saturating_sub(at) < RECENT_SECONDS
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

    /// Whether a recent one stays however many newer ones follow it. An Hourly one comes at
    /// most once an hour, so its count alone keeps a day of them.
    const fn outlives_count(self, preview: bool) -> bool {
        matches!(self, Self::Asked) && !preview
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

/// Whether a Volume's snapshots, `snapshot_bytes` of them, take more than half of `limit`,
/// from [`share_limit`]. A Volume without a bound is never over.
#[must_use]
pub const fn volume_over(snapshot_bytes: u64, limit: Option<u64>) -> bool {
    match limit {
        Some(limit) => snapshot_bytes as u128 * 2 > limit as u128,
        None => false,
    }
}

/// The largest bound a Volume held before a shrink, and when it last shrank.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shrunk {
    pub from: u64,
    pub at: i64,
}

impl Shrunk {
    /// A shrink at `now` of a Volume holding `bound`. One soon after another keeps the
    /// larger bound, so a shrink in steps costs no more snapshots than one. One no person
    /// `signed` stays recent until a person shrinks the Volume.
    #[must_use]
    pub fn of(bound: u64, before: Option<Self>, now: i64, signed: bool) -> Self {
        Self {
            from: share_limit(bound, before, now),
            at: if signed { now } else { i64::MAX },
        }
    }
}

impl std::fmt::Display for Shrunk {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}@{}", self.from, self.at)
    }
}

impl std::str::FromStr for Shrunk {
    type Err = std::num::ParseIntError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (from, at) = value.split_once('@').unwrap_or((value, ""));
        Ok(Self {
            from: from.parse()?,
            at: at.parse()?,
        })
    }
}

/// The limit a Volume's snapshots may take half of: its `bound`, or for a while after a
/// shrink the larger one it held, so a shrink lets go of no recent snapshot at once.
#[must_use]
pub fn share_limit(bound: u64, shrunk: Option<Shrunk>, now: i64) -> u64 {
    shrunk
        .filter(|shrunk| recent(shrunk.at, now))
        .map_or(bound, |shrunk| shrunk.from.max(bound))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listed<P> {
    /// The part after `@`.
    pub name: String,
    pub point: P,
    /// Unix seconds, from the Server's clock.
    pub created: i64,
    /// ZFS holds it: a send, a backup base or a restore's source reads it.
    pub held: bool,
}

/// Where a Volume's newest snapshot is in `listed`. A Mirror's own points are no one's
/// restore point, so none counts.
fn newest<P>(listed: &[Listed<P>]) -> Option<usize> {
    (listed.iter()).position(|snapshot| Kind::of(&snapshot.name).is_some())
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
/// `keep` names the points a Baton record holds. An Asked one past its count goes only
/// once it is no longer recent at `now`. Over half its bound, the Volume lets its Hourly
/// ones go first, then its passes, then those asked for.
#[must_use]
pub fn prune<P: PartialEq>(
    listed: &[Listed<P>],
    keep: &[P],
    pressure: Pressure,
    preview: bool,
    now: i64,
) -> Prune {
    let newest = newest(listed);
    let maygo = |index: usize, snapshot: &Listed<P>| {
        Some(index) != newest
            && !snapshot.held
            && !keep.contains(&snapshot.point)
            && Kind::of(&snapshot.name).is_some_and(|kind| kind.kept(preview).is_some())
    };
    let mut seen = std::collections::HashMap::<Kind, usize>::new();
    let mut gone = Vec::new();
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
        let beyond = kind.kept(preview).is_some_and(|kept| count > kept)
            && !(kind.outlives_count(preview) && recent(snapshot.created, now));
        if beyond {
            gone.push(snapshot.name.clone());
        } else if let Some(rank) = kind.room_rank() {
            rest.push((rank, index, snapshot.name.clone()));
        }
    }
    gone.reverse();
    let for_room = if pressure == Pressure::Volume {
        rest.sort_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
        rest.into_iter().map(|(_, _, name)| name).collect()
    } else {
        Vec::new()
    };
    Prune {
        now: gone,
        for_room,
    }
}

/// What a pressed Pool loses with a snapshot, the least first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Loss {
    /// A point a copy between Servers left behind, which nothing holds any more.
    Leftover,
    /// A restore point Ployz took, with a newer one after it.
    Older,
    /// A point a Mirror holds.
    Mirrored,
    /// A Volume's newest restore point, when Ployz took it.
    Newest,
    /// One a person took.
    Taken,
}

impl Loss {
    fn of<P>(snapshot: &Listed<P>, newest: bool) -> Option<Self> {
        match Kind::of(&snapshot.name) {
            Some(_) if snapshot.held => None,
            Some(Kind::Manual) => Some(Self::Taken),
            Some(_) if newest => Some(Self::Newest),
            Some(_) => Some(Self::Older),
            None if snapshot.name.parse::<SnapshotName>().is_err() => None,
            None if snapshot.held => Some(Self::Mirrored),
            None => Some(Self::Leftover),
        }
    }
}

/// One snapshot of a pressed Pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spare {
    /// Its Volume's place in the list [`spares`] was given.
    pub volume: usize,
    pub name: String,
    pub loss: Loss,
    created: i64,
}

impl Spare {
    /// Whether it goes while the Pool is under `pressure`.
    #[must_use]
    pub fn goes(&self, pressure: Pressure) -> bool {
        match pressure {
            Pressure::Calm | Pressure::Volume => false,
            Pressure::Pool => self.loss <= Loss::Older,
            Pressure::Full => true,
        }
    }
}

/// The order a pressed Pool lets its Volumes' snapshots go in, one at a time until it is no
/// longer pressed: by [`Loss`], and of the same loss the newest first, whichever Volume they
/// are of, so writes that fill the Pool cost the snapshots taken since and not the older ones.
/// A Mirror's points go oldest first, since its next pull sends the newest.
#[must_use]
pub fn spares<P: PartialEq>(volumes: &[Vec<Listed<P>>], keep: &[P]) -> Vec<Spare> {
    let mut spares: Vec<Spare> = volumes
        .iter()
        .enumerate()
        .flat_map(|(volume, listed)| {
            let newest = newest(listed);
            listed
                .iter()
                .enumerate()
                .filter(|(_, snapshot)| !keep.contains(&snapshot.point))
                .filter_map(move |(index, snapshot)| {
                    Some(Spare {
                        volume,
                        name: snapshot.name.clone(),
                        loss: Loss::of(snapshot, Some(index) == newest)?,
                        created: snapshot.created,
                    })
                })
        })
        .collect();
    spares.sort_by_key(|spare| {
        let oldest_first = spare.loss == Loss::Mirrored;
        let age = if oldest_first {
            spare.created
        } else {
            -spare.created
        };
        (spare.loss, age)
    });
    spares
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
                created: 0,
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
                created: 0,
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
        let prune = prune(&listed(&names), &[], Pressure::Calm, false, RECENT_SECONDS);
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
    fn a_snapshot_asked_for_in_the_last_week_stays_past_its_count() {
        let mut names: Vec<String> = (0..12).map(|n| format!("asked-{n}-web")).collect();
        names.extend((0..26).map(|hour| format!("hourly-{hour}")));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut snapshots = listed(&names);
        for snapshot in &mut snapshots {
            snapshot.created = 100;
        }
        let gone = |now, preview| prune(&snapshots, &[], Pressure::Calm, preview, now).now;
        let hourly = ["hourly-25", "hourly-24"];
        assert_eq!(gone(100, false), hourly);
        assert_eq!(gone(99, false), hourly, "the clock went back");
        assert_eq!(gone(99 + RECENT_SECONDS, false), hourly);
        assert_eq!(
            gone(100 + RECENT_SECONDS, false),
            [hourly.as_slice(), &["asked-11-web", "asked-10-web"]].concat()
        );
        assert_eq!(gone(100, true).len(), 37, "a preview keeps none of either");
    }

    #[test]
    fn a_shrunk_volumes_snapshots_keep_the_larger_limits_share_for_a_week() {
        const DAY: i64 = 24 * 60 * 60;
        let first = Shrunk::of(5_000, None, 0, true);
        assert_eq!(share_limit(1_200, Some(first), 7 * DAY - 1), 5_000);
        assert_eq!(share_limit(1_200, Some(first), 7 * DAY), 1_200);
        assert_eq!(share_limit(8_000, Some(first), DAY), 8_000);

        let second = Shrunk::of(1_200, Some(first), 6 * DAY, true);
        assert_eq!(share_limit(1_000, Some(second), 12 * DAY), 5_000);
        let later = Shrunk::of(1_200, Some(first), 8 * DAY, true);
        assert_eq!(share_limit(1_000, Some(later), 9 * DAY), 1_200);

        let waits = Shrunk::of(5_000, None, 0, false);
        assert_eq!(share_limit(1_200, Some(waits), 400 * DAY), 5_000);
        assert_eq!(waits.to_string().parse(), Ok(waits));
        let signed = Shrunk::of(1_200, Some(waits), 400 * DAY, true);
        assert_eq!(share_limit(1_000, Some(signed), 407 * DAY - 1), 5_000);
        assert_eq!(share_limit(1_000, Some(signed), 407 * DAY), 1_000);

        assert_eq!(second.to_string().parse(), Ok(second));
        assert!("5000".parse::<Shrunk>().is_err());
    }

    #[test]
    fn nothing_lets_go_of_the_newest_a_held_one_a_batons_point_or_another_parts_snapshot() {
        let mut snapshots = listed(&["hourly-1", "hourly-2", "pass-ab-1", "by-hand", "manual-a"]);
        let mut mirrored = listed(&["w-0-9", "hourly-1"]);
        for held in [snapshots.get_mut(1), mirrored.get_mut(0)] {
            held.expect("a snapshot").held = true;
        }
        let half = prune(&mirrored, &[], Pressure::Volume, false, 0);
        assert_eq!(half, Prune::default());
        let gone: Vec<String> = spares(&[snapshots, mirrored], &[2])
            .into_iter()
            .filter(|spare| spare.goes(Pressure::Pool))
            .map(|spare| spare.name)
            .collect();
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn a_pressed_pool_lets_leftovers_go_first_then_its_newest_and_a_persons_own_last() {
        let at = |names: &[(&str, i64)]| -> Vec<Listed<usize>> {
            let mut snapshots = listed(&names.iter().map(|(name, _)| *name).collect::<Vec<_>>());
            for (snapshot, (_, created)) in snapshots.iter_mut().zip(names) {
                snapshot.created = *created;
            }
            snapshots
        };
        let mut volumes = [
            at(&[("hourly-9", 90), ("manual-a", 50), ("asked-d1-web", 20)]),
            at(&[
                ("w-0-95", 95),
                ("w-0-85", 85),
                ("hourly-8", 80),
                ("hourly-7", 70),
                ("w-0-60", 60),
                ("pass-ab-1", 10),
                ("f-5", 5),
            ]),
        ];
        for held in volumes[1].iter_mut().take(2) {
            held.held = true;
        }
        let order = spares(&volumes, &[]);
        let names = |pressure| -> Vec<&str> {
            order
                .iter()
                .filter(|spare| spare.goes(pressure))
                .map(|spare| spare.name.as_str())
                .collect()
        };
        let first = ["w-0-60", "f-5", "hourly-7", "asked-d1-web", "pass-ab-1"];
        let last = ["w-0-85", "w-0-95", "hourly-9", "hourly-8", "manual-a"];
        assert_eq!(names(Pressure::Pool), first);
        assert_eq!(names(Pressure::Full), [first.as_slice(), &last].concat());
        assert!(names(Pressure::Calm).is_empty());
    }

    /// Who a generated snapshot is for.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum For {
        Person,
        Ployz,
        /// A copy between Servers, as a Mirror's point is; a held one still may go.
        Copy,
        /// Someone's own, made beside Ployz.
        Other,
    }

    /// xorshift64: a fixed seed keeps a failure reproducible.
    struct Draw(u64);

    impl Draw {
        fn below(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }
    }

    #[test]
    fn a_persons_snapshot_goes_only_once_nothing_else_may_on_any_volume() {
        let shapes = [
            ("manual-", For::Person),
            ("hourly-", For::Ployz),
            ("pass-", For::Ployz),
            ("asked-", For::Ployz),
            ("backup-", For::Ployz),
            ("w-0-", For::Copy),
            ("w-3-", For::Copy),
            ("f-", For::Copy),
            ("dep-", For::Copy),
            ("by-hand-", For::Other),
        ];
        let mut draw = Draw(0x9E37_79B9_7F4A_7C15);
        let mut spent = 0;
        for case in 0..20_000 {
            let mut point = 0;
            let mut keep = Vec::new();
            let (mut persons, mut others) = (Vec::new(), Vec::new());
            let volumes: Vec<Vec<Listed<usize>>> = (0..=draw.below(3) as usize)
                .map(|volume| {
                    let mut created = 100;
                    (0..draw.below(6))
                        .map(|_| {
                            point += 1;
                            created -= draw.below(20) as i64;
                            let shape = draw.below(shapes.len() as u64) as usize;
                            let (prefix, whose) = shapes[shape];
                            let name = format!("{prefix}{point}");
                            let held = draw.below(3) == 0;
                            let kept = draw.below(8) == 0;
                            if kept {
                                keep.push(point);
                            }
                            let may_go = !kept
                                && match whose {
                                    For::Person | For::Ployz => !held,
                                    For::Copy => true,
                                    For::Other => false,
                                };
                            if may_go {
                                let list = match whose {
                                    For::Person => &mut persons,
                                    For::Ployz | For::Copy | For::Other => &mut others,
                                };
                                list.push((volume, name.clone()));
                            }
                            Listed {
                                name,
                                point,
                                created,
                                held,
                            }
                        })
                        .collect()
                })
                .collect();
            let order: Vec<(usize, String)> = spares(&volumes, &keep)
                .into_iter()
                .map(|spare| (spare.volume, spare.name))
                .collect();
            let (before, last) = order.split_at(order.len().saturating_sub(persons.len()));
            let sorted = |list: &[(usize, String)]| {
                let mut list = list.to_vec();
                list.sort();
                list
            };
            assert_eq!(
                (sorted(before), sorted(last)),
                (sorted(&others), sorted(&persons)),
                "case {case}: {volumes:?} keeping {keep:?} went {order:?}"
            );
            spent += persons.len();
        }
        assert!(spent > 0, "with nothing else left, a person's own go too");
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
        let prune = prune(&snapshots, &[], Pressure::Volume, false, RECENT_SECONDS);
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
