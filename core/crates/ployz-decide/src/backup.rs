use std::time::{Duration, SystemTime};

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub use ployz_core::backup::Tier;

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
    pub abandon_after: Duration,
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
        abandon_after: Duration::from_secs(14 * 24 * 60 * 60),
    };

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

/// When the snapshot of the newest backup of each tier the catalog lists was taken, `None`
/// for a tier with none.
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

    fn at_least(&self, tier: Tier) -> Option<SystemTime> {
        Tier::ALL
            .into_iter()
            .filter(|other| *other >= tier)
            .filter_map(|other| self.of(other))
            .max()
    }
}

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

/// A backup the Volume's catalog lists: its manifest and every object it names are in the
/// bucket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Listed<B> {
    pub backup: B,
    pub tier: Tier,
    pub snapped: SystemTime,
    pub base: Option<B>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pending<B> {
    pub upload: B,
    pub started: SystemTime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Plan<B> {
    Skip { holds: B },
    Diff { base: B },
    Full,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Since {
    Written,
    Quiet,
    Elsewhere,
}

#[must_use]
pub fn plan<B: Copy>(tier: Tier, listed: &[Listed<B>], since: impl Fn(&B) -> Since) -> Plan<B> {
    if tier == Tier::Hourly
        && let Some(holds) = listed
            .iter()
            .filter(|listed| since(&listed.backup) == Since::Quiet)
            .max_by_key(|listed| listed.snapped)
    {
        return Plan::Skip {
            holds: holds.backup,
        };
    }
    plan_against_base(tier, listed, since)
}

#[cfg(feature = "verify-mutations")]
#[must_use]
pub fn plan_ignoring_newer<B: Copy>(
    tier: Tier,
    listed: &[Listed<B>],
    since: impl Fn(&B) -> Since,
) -> Plan<B> {
    plan_against_base(tier, listed, since)
}

fn plan_against_base<B: Copy>(
    tier: Tier,
    listed: &[Listed<B>],
    since: impl Fn(&B) -> Since,
) -> Plan<B> {
    let Some(least) = tier.least_base() else {
        return Plan::Full;
    };
    let Some(base) = listed
        .iter()
        .filter(|candidate| candidate.tier >= least)
        .max_by_key(|candidate| candidate.snapped)
    else {
        return Plan::Full;
    };
    match since(&base.backup) {
        Since::Written => Plan::Diff { base: base.backup },
        Since::Quiet => Plan::Skip { holds: base.backup },
        Since::Elsewhere => Plan::Full,
    }
}

#[must_use]
pub fn publishes<B: Copy + Eq>(
    listed: &[Listed<B>],
    pending: &[Pending<B>],
    upload: B,
    base: Option<B>,
) -> bool {
    pending.iter().any(|held| held.upload == upload)
        && base.is_none_or(|base| listed.iter().any(|listed| listed.backup == base))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Pruned<B> {
    pub removed: Vec<B>,
    pub abandoned: Vec<B>,
}

impl<B> Pruned<B> {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.abandoned.is_empty()
    }
}

#[must_use]
pub fn prune<B: Copy + Eq>(
    schedule: &Schedule,
    listed: &[Listed<B>],
    pending: &[Pending<B>],
    now: SystemTime,
) -> Pruned<B> {
    let mut removed: Vec<B> = listed
        .iter()
        .filter(|backup| backup.snapped + schedule.kept(backup.tier) <= now)
        .map(|backup| backup.backup)
        .collect();
    while let Some(depended) = removed.iter().position(|backup| {
        listed
            .iter()
            .any(|other| other.base == Some(*backup) && !removed.contains(&other.backup))
    }) {
        removed.swap_remove(depended);
    }
    Pruned {
        removed,
        abandoned: pending
            .iter()
            .filter(|held| held.started + schedule.abandon_after <= now)
            .map(|held| held.upload)
            .collect(),
    }
}

/// When [`prune`] removes each listed backup: once its own tier's time is up and every
/// backup built on it is gone.
#[must_use]
pub fn kept_until<B: Copy + Eq>(schedule: &Schedule, listed: &[Listed<B>]) -> Vec<SystemTime> {
    fn until<B: Copy + Eq>(
        schedule: &Schedule,
        listed: &[Listed<B>],
        backup: &Listed<B>,
        depth: usize,
    ) -> SystemTime {
        let own = backup.snapped + schedule.kept(backup.tier);
        if depth > listed.len() {
            return own;
        }
        listed
            .iter()
            .filter(|other| other.base == Some(backup.backup))
            .map(|other| until(schedule, listed, other, depth + 1))
            .fold(own, SystemTime::max)
    }
    listed
        .iter()
        .map(|backup| until(schedule, listed, backup, 0))
        .collect()
}

#[cfg(feature = "verify-mutations")]
#[must_use]
pub fn prune_ignoring_dependents<B: Copy + Eq>(
    schedule: &Schedule,
    listed: &[Listed<B>],
    pending: &[Pending<B>],
    now: SystemTime,
) -> Pruned<B> {
    let kept_dependents: Vec<Listed<B>> = listed
        .iter()
        .map(|backup| Listed {
            base: None,
            ..*backup
        })
        .collect();
    prune(schedule, &kept_dependents, pending, now)
}

#[must_use]
pub fn swept<B: Copy + Ord>(
    upload: B,
    next: B,
    listed: &[Listed<B>],
    pending: &[Pending<B>],
) -> bool {
    upload < next && unnamed(upload, listed, pending)
}

#[cfg(feature = "verify-mutations")]
#[must_use]
pub fn swept_by_listing<B: Copy + Ord>(
    upload: B,
    listed: &[Listed<B>],
    pending: &[Pending<B>],
) -> bool {
    unnamed(upload, listed, pending)
}

fn unnamed<B: Copy + Eq>(upload: B, listed: &[Listed<B>], pending: &[Pending<B>]) -> bool {
    !listed.iter().any(|backup| backup.backup == upload)
        && !pending.iter().any(|held| held.upload == upload)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<D> {
    pub generation: u64,
    pub digest: D,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Accept {
    Same,
    Take,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    Older,
    Forked,
}

pub fn accept<D: PartialEq>(
    held: Option<&Record<D>>,
    offered: &Record<D>,
) -> Result<Accept, Refused> {
    let Some(held) = held else {
        return Ok(Accept::Take);
    };
    match offered.generation.cmp(&held.generation) {
        std::cmp::Ordering::Less => Err(Refused::Older),
        std::cmp::Ordering::Equal if offered.digest == held.digest => Ok(Accept::Same),
        std::cmp::Ordering::Equal => Err(Refused::Forked),
        std::cmp::Ordering::Greater => Ok(Accept::Take),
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
            (4, "b", Ok(Accept::Take)),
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
            Ok(Accept::Take)
        );
    }

    #[test]
    fn a_backup_is_kept_until_prune_removes_it() {
        let schedule = Schedule::FIXED;
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
        let listed = [
            Listed {
                backup: 1,
                tier: Tier::Weekly,
                snapped: start,
                base: None,
            },
            Listed {
                backup: 2,
                tier: Tier::Daily,
                snapped: start + DAY * 20,
                base: Some(1),
            },
            Listed {
                backup: 3,
                tier: Tier::Hourly,
                snapped: start + DAY * 26,
                base: Some(2),
            },
            Listed {
                backup: 4,
                tier: Tier::Monthly,
                snapped: start + DAY,
                base: None,
            },
        ];
        let kept = kept_until(&schedule, &listed);
        assert_eq!(kept.get(..2), Some(&[start + DAY * 28; 2][..]));
        for (backup, until) in listed.iter().zip(&kept) {
            let second = Duration::from_secs(1);
            assert!(
                !prune(&schedule, &listed, &[], *until - second)
                    .removed
                    .contains(&backup.backup)
            );
            assert!(
                prune(&schedule, &listed, &[], *until)
                    .removed
                    .contains(&backup.backup)
            );
        }
        let held = [
            Listed {
                backup: 1,
                tier: Tier::Hourly,
                snapped: start,
                base: None,
            },
            Listed {
                backup: 2,
                tier: Tier::Weekly,
                snapped: start + HOUR,
                base: Some(1),
            },
        ];
        assert_eq!(
            kept_until(&schedule, &held).first(),
            Some(&(start + HOUR + DAY * 28))
        );
    }
}
