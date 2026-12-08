//! A Volume's backups in the Organization's bucket: which tier its Server uploads when,
//! against which base, which backups a prune deletes and in what order, and which bucket
//! record a Server accepts.
//!
//! The schedule is fixed. Hourly diffs go against the newest daily or fuller backup, and
//! daily diffs against the newest weekly or monthly. Weeklies are fulls, and a weekly
//! uploaded a month after the last monthly goes under the monthly prefix. The Server prunes
//! a backup once its tier's time from its snapshot is up, and never one that a backup still
//! kept depends on.

use std::time::{Duration, SystemTime};

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Tier {
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

impl Tier {
    pub const ALL: [Self; 4] = [Self::Hourly, Self::Daily, Self::Weekly, Self::Monthly];

    /// The bucket prefix its objects go under.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Hourly => "hourly/",
            Self::Daily => "daily/",
            Self::Weekly => "weekly/",
            Self::Monthly => "monthly/",
        }
    }

    /// Whether every backup of the tier is a full, written even when nothing changed.
    #[must_use]
    pub const fn full(self) -> bool {
        matches!(self, Self::Weekly | Self::Monthly)
    }

    /// The least tier a diff of this tier may go against, `None` for a full.
    #[must_use]
    pub const fn base(self) -> Option<Self> {
        match self {
            Self::Hourly => Some(Self::Daily),
            Self::Daily => Some(Self::Weekly),
            Self::Weekly | Self::Monthly => None,
        }
    }
}

/// How often each tier is uploaded and how long a backup of it is kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schedule {
    pub hour: Duration,
    pub day: Duration,
    pub week: Duration,
    pub month: Duration,
    pub hourly_kept: Duration,
    pub daily_kept: Duration,
    pub weekly_kept: Duration,
    pub monthly_kept: Duration,
}

impl Schedule {
    pub const FIXED: Self = Self {
        hour: HOUR,
        day: DAY,
        week: Duration::from_secs(7 * 24 * 60 * 60),
        month: Duration::from_secs(30 * 24 * 60 * 60),
        hourly_kept: Duration::from_secs(2 * 24 * 60 * 60),
        daily_kept: Duration::from_secs(7 * 24 * 60 * 60),
        weekly_kept: Duration::from_secs(28 * 24 * 60 * 60),
        monthly_kept: Duration::from_secs(90 * 24 * 60 * 60),
    };

    /// How long a backup of the tier is kept after its snapshot.
    #[must_use]
    pub const fn kept(&self, tier: Tier) -> Duration {
        match tier {
            Tier::Hourly => self.hourly_kept,
            Tier::Daily => self.daily_kept,
            Tier::Weekly => self.weekly_kept,
            Tier::Monthly => self.monthly_kept,
        }
    }
}

/// When the snapshot of the newest listed backup of each tier was taken, `None` for a tier
/// with none.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Newest {
    pub hourly: Option<SystemTime>,
    pub daily: Option<SystemTime>,
    pub weekly: Option<SystemTime>,
    pub monthly: Option<SystemTime>,
}

impl Newest {
    const fn of(&self, tier: Tier) -> Option<SystemTime> {
        match tier {
            Tier::Hourly => self.hourly,
            Tier::Daily => self.daily,
            Tier::Weekly => self.weekly,
            Tier::Monthly => self.monthly,
        }
    }

    /// The newest snapshot among `tier` and every fuller one.
    fn at_least(&self, tier: Tier) -> Option<SystemTime> {
        Tier::ALL
            .into_iter()
            .filter(|other| *other >= tier)
            .filter_map(|other| self.of(other))
            .max()
    }
}

/// The tier a Volume uploads at `now`, or `None` while every tier is recent enough. The
/// fullest tier due wins, and an upload of a fuller tier counts for every lesser one.
#[must_use]
pub fn due(schedule: &Schedule, newest: &Newest, now: SystemTime) -> Option<Tier> {
    let older = |since: Option<SystemTime>, period: Duration| {
        since.is_none_or(|since| {
            now.duration_since(since)
                .is_ok_and(|elapsed| elapsed >= period)
        })
    };
    if older(newest.at_least(Tier::Weekly), schedule.week) {
        return Some(if older(newest.monthly, schedule.month) {
            Tier::Monthly
        } else {
            Tier::Weekly
        });
    }
    if older(newest.at_least(Tier::Daily), schedule.day) {
        return Some(Tier::Daily);
    }
    older(newest.at_least(Tier::Hourly), schedule.hour).then_some(Tier::Hourly)
}

/// When a backup of `tier` snapshotted at `snapped` is up for pruning.
#[must_use]
pub fn ends(schedule: &Schedule, tier: Tier, snapped: SystemTime) -> SystemTime {
    snapped + schedule.kept(tier)
}

/// Whether an upload still running at `now` may write its manifest. One past its tier's
/// time would list a backup a prune may already be deleting.
#[must_use]
pub fn worth_finishing(
    schedule: &Schedule,
    tier: Tier,
    snapped: SystemTime,
    now: SystemTime,
) -> bool {
    now < ends(schedule, tier, snapped)
}

/// A backup whose manifest is in the bucket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Listed<B> {
    pub backup: B,
    pub tier: Tier,
    /// When its snapshot was taken.
    pub snapped: SystemTime,
    /// The backup it is a diff against, `None` for a full.
    pub base: Option<B>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Plan<B> {
    /// Nothing was written since the base, so the diff would be empty.
    Skip,
    Diff {
        base: B,
    },
    Full,
}

/// What an upload of `tier` starting at `now` writes, given the listed backups. A diff goes
/// against the newest backup at least as full as the tier's base, only if that base ends no
/// earlier than the diff: by the time a prune may take the base, the diff is up for pruning
/// too, whatever any Server's view of the bucket. Otherwise the upload is a full. A full is
/// never skipped, so a Volume nobody writes still has a chain within a week.
#[must_use]
pub fn plan<B: Copy>(
    schedule: &Schedule,
    tier: Tier,
    listed: &[Listed<B>],
    written_since: impl Fn(&B) -> bool,
    now: SystemTime,
) -> Plan<B> {
    plan_with(schedule, tier, listed, written_since, now, true)
}

/// [`plan`], except that a diff goes against its base however soon the base ends.
#[cfg(feature = "verify-mutations")]
#[must_use]
pub fn plan_past_ending_base<B: Copy>(
    schedule: &Schedule,
    tier: Tier,
    listed: &[Listed<B>],
    written_since: impl Fn(&B) -> bool,
    now: SystemTime,
) -> Plan<B> {
    plan_with(schedule, tier, listed, written_since, now, false)
}

fn plan_with<B: Copy>(
    schedule: &Schedule,
    tier: Tier,
    listed: &[Listed<B>],
    written_since: impl Fn(&B) -> bool,
    now: SystemTime,
    outlived: bool,
) -> Plan<B> {
    let Some(least) = tier.base() else {
        return Plan::Full;
    };
    let Some(base) = listed
        .iter()
        .filter(|candidate| candidate.tier >= least)
        .max_by_key(|candidate| candidate.snapped)
    else {
        return Plan::Full;
    };
    if outlived && ends(schedule, base.tier, base.snapped) < ends(schedule, tier, now) {
        return Plan::Full;
    }
    if written_since(&base.backup) {
        Plan::Diff { base: base.backup }
    } else {
        Plan::Skip
    }
}

/// One delete a prune sends.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Delete<B> {
    Manifest(B),
    Objects(B),
}

/// What a prune at `now` deletes, in order, given the backups whose manifests it listed and
/// the ones whose objects it found with no manifest. A backup goes an hour past its end, so
/// Servers whose clocks differ by less than that agree. It goes only once nothing listed and
/// kept depends on it, and diffs before the backups they depend on. Each manifest goes before
/// its objects, so a prune cut short leaves objects with no manifest, which the next prune
/// takes, and never a manifest naming a deleted object.
#[must_use]
pub fn prune<B: Copy + Eq>(
    schedule: &Schedule,
    listed: &[Listed<B>],
    orphans: &[(B, Tier, SystemTime)],
    now: SystemTime,
) -> Vec<Delete<B>> {
    let over =
        |tier: Tier, snapped: SystemTime| ends(schedule, tier, snapped) + schedule.hour <= now;
    let mut going: Vec<&Listed<B>> = listed
        .iter()
        .filter(|backup| over(backup.tier, backup.snapped))
        .collect();
    loop {
        let before = going.len();
        let kept: Vec<B> = listed
            .iter()
            .filter(|backup| !going.iter().any(|gone| gone.backup == backup.backup))
            .map(|backup| backup.backup)
            .collect();
        going.retain(|backup| {
            !listed
                .iter()
                .any(|other| other.base == Some(backup.backup) && kept.contains(&other.backup))
        });
        if going.len() == before {
            break;
        }
    }
    going.sort_by_key(|backup| std::cmp::Reverse(backup.snapped));
    going
        .into_iter()
        .flat_map(|backup| {
            [
                Delete::Manifest(backup.backup),
                Delete::Objects(backup.backup),
            ]
        })
        .chain(
            orphans
                .iter()
                .filter(|(_, tier, snapped)| over(*tier, *snapped))
                .map(|(backup, _, _)| Delete::Objects(*backup)),
        )
        .collect()
}

/// Which version of the bucket record a Server holds: a person signs each new one with a
/// higher generation, and its digest names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<D> {
    pub generation: u64,
    pub digest: D,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Accept {
    /// The record this Server holds already.
    Same,
    /// Newer than the one held, or the first: hold it.
    Newer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    /// Older than the record this Server holds.
    Older,
    /// Signed at the generation this Server holds, but another record.
    Forked,
}

/// Whether a Server holding `held` takes `offered`. A replayed older record, or a second one
/// signed at the same generation, never replaces the one it holds.
pub fn accept<D: PartialEq>(
    held: Option<&Record<D>>,
    offered: &Record<D>,
) -> Result<Accept, Refused> {
    let Some(held) = held else {
        return Ok(Accept::Newer);
    };
    match offered.generation.cmp(&held.generation) {
        std::cmp::Ordering::Less => Err(Refused::Older),
        std::cmp::Ordering::Equal if offered.digest == held.digest => Ok(Accept::Same),
        std::cmp::Ordering::Equal => Err(Refused::Forked),
        std::cmp::Ordering::Greater => Ok(Accept::Newer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_never_swaps_its_bucket_record_for_an_older_or_forked_one() {
        let held = Record {
            generation: 3,
            digest: "a",
        };
        for (generation, digest, answer) in [
            (2, "a", Err(Refused::Older)),
            (2, "b", Err(Refused::Older)),
            (3, "a", Ok(Accept::Same)),
            (3, "b", Err(Refused::Forked)),
            (4, "b", Ok(Accept::Newer)),
        ] {
            assert_eq!(
                accept(Some(&held), &Record { generation, digest }),
                answer,
                "{generation} {digest}"
            );
        }
        assert_eq!(
            accept(
                None,
                &Record {
                    generation: 1,
                    digest: "a"
                }
            ),
            Ok(Accept::Newer)
        );
    }
}
