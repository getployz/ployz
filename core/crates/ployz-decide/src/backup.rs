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
    /// How long before its period ends a backup is due. Checks an hour apart reach a Volume
    /// sooner or later in their pass, so one can come just short of an hour after the last.
    pub early: Duration,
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
        early: Duration::from_secs(10 * 60),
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
                .is_ok_and(|elapsed| elapsed + schedule.early >= period)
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
    let Some(base) = newest_from(least, listed) else {
        return Plan::Full;
    };
    match since(&base.backup) {
        Since::Written => Plan::Diff { base: base.backup },
        Since::Quiet => Plan::Skip { holds: base.backup },
        Since::Elsewhere => Plan::Full,
    }
}

#[must_use]
pub fn uploads_to_hold<B: Copy + Eq>(listed: &[Listed<B>], pending: &[Pending<B>]) -> Vec<B> {
    let mut held: Vec<B> = pending.iter().map(|pending| pending.upload).collect();
    let leasts = Tier::ALL.into_iter().filter_map(Tier::least_base);
    for least in std::iter::once(Tier::Hourly).chain(leasts) {
        if let Some(newest) = newest_from(least, listed)
            && !held.contains(&newest.backup)
        {
            held.push(newest.backup);
        }
    }
    held
}

fn newest_from<B>(least: Tier, listed: &[Listed<B>]) -> Option<&Listed<B>> {
    listed
        .iter()
        .filter(|candidate| candidate.tier >= least)
        .max_by_key(|candidate| candidate.snapped)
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
    Pruned {
        removed: listed
            .iter()
            .zip(kept_until(schedule, listed))
            .filter(|(_, until)| *until <= now)
            .map(|(backup, _)| backup.backup)
            .collect(),
        abandoned: pending
            .iter()
            .filter(|held| held.started + schedule.abandon_after <= now)
            .map(|held| held.upload)
            .collect(),
    }
}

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

pub fn stands<D: Ord, C>(changes: impl IntoIterator<Item = (Record<D>, C)>) -> Option<C> {
    changes
        .into_iter()
        .max_by(|(a, _), (b, _)| (a.generation, &a.digest).cmp(&(b.generation, &b.digest)))
        .map(|(_, change)| change)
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
    fn hourly_checks_that_reach_a_volume_unevenly_take_every_backup_once() {
        let schedule = Schedule::FIXED;
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
        let mut newest = Newest::default();
        let mut taken = Vec::new();
        for check in 0..24 * 36 {
            let into_the_pass = Duration::from_secs(
                [265, 9, 41, 8, 0, 130]
                    .into_iter()
                    .cycle()
                    .nth(check)
                    .unwrap(),
            );
            let now = start + HOUR * u32::try_from(check).unwrap() + into_the_pass;
            let tier = due(&schedule, &newest, now).unwrap();
            let kept = match tier {
                Tier::Hourly => &mut newest.hourly,
                Tier::Daily => &mut newest.daily,
                Tier::Weekly => &mut newest.weekly,
                Tier::Monthly => &mut newest.monthly,
            };
            *kept = Some(now);
            if tier != Tier::Hourly {
                taken.push((check, tier));
            }
            for restarted in [1, 30, 49] {
                assert_eq!(
                    due(
                        &schedule,
                        &newest,
                        now + Duration::from_secs(60 * restarted)
                    ),
                    None
                );
            }
        }
        let expected: Vec<_> = (0..36)
            .map(|day| {
                let tier = match day {
                    0 | 35 => Tier::Monthly,
                    _ if day % 7 == 0 => Tier::Weekly,
                    _ => Tier::Daily,
                };
                (day * 24, tier)
            })
            .collect();
        assert_eq!(taken, expected);
    }

    #[test]
    fn holds_only_what_the_next_upload_of_each_tier_reads() {
        let start = SystemTime::UNIX_EPOCH + DAY * 100;
        let entry = |backup: u32, tier| Listed {
            backup,
            tier,
            snapped: start + HOUR * backup,
            base: None,
        };
        let listed = [
            entry(0, Tier::Monthly),
            entry(1, Tier::Weekly),
            entry(2, Tier::Daily),
            entry(3, Tier::Daily),
            entry(4, Tier::Hourly),
            entry(5, Tier::Hourly),
        ];
        let pending = [Pending {
            upload: 6,
            started: start,
        }];
        let mut held = uploads_to_hold(&listed, &pending);
        held.sort_unstable();
        assert_eq!(held, [1, 3, 5, 6]);
        for since in [Since::Written, Since::Quiet] {
            for tier in Tier::ALL {
                let all = plan(tier, &listed, |_| since);
                let only_held = plan(tier, &listed, |backup| {
                    if held.contains(backup) {
                        since
                    } else {
                        Since::Elsewhere
                    }
                });
                assert_eq!(only_held, all, "{tier:?} {since:?}");
            }
        }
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
