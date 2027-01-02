//! The `machine.db` record of which images each Service ran on this Machine, and the choice
//! of what Image Cleanup may remove: by version, counted per Service and not per repository,
//! which two projects' Services of one name share.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ployz_core::{DiskSpace, ImageSummary, Namespace, RETENTION_TAG, ServiceId};
use rusqlite::{TransactionBehavior, params};

use super::spec_store::{Error, MachineSpecStore};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS image_runs (
    namespace  TEXT NOT NULL,
    service_id TEXT NOT NULL,
    image      TEXT NOT NULL,
    ran_at     INTEGER NOT NULL,
    after_gap  INTEGER NOT NULL,
    seen_at    INTEGER NOT NULL,
    PRIMARY KEY (namespace, service_id, image)
);
";

const KEEP: usize = 10;
const KEEP_UNRUN_PER_REPOSITORY: usize = 3;
const IDLE_SECONDS: i64 = 7 * 24 * 60 * 60;
pub(super) const HOLD_SECONDS: i64 = 60 * 60;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct ServiceKey {
    namespace: Namespace,
    service_id: ServiceId,
}

impl ServiceKey {
    pub(crate) const fn new(namespace: Namespace, service_id: ServiceId) -> Self {
        Self {
            namespace,
            service_id,
        }
    }
}

/// One image a Service's copies took traffic on here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ImageRun {
    pub(super) service: ServiceKey,
    /// Docker's image ID.
    pub(super) image: String,
    /// Unix milliseconds a copy on this image last went In.
    pub(super) ran_at: i64,
    /// The Service may have run images before this one that were never recorded, as on a
    /// Machine upgraded from a release without this record.
    pub(super) after_gap: bool,
    /// Unix seconds the Service last had a copy in the Cluster.
    pub(super) seen_at: i64,
}

/// How many versions before the running one Image Cleanup leaves each Service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Keep {
    History,
    Three,
    Previous,
}

impl Keep {
    const fn versions(self) -> usize {
        match self {
            Self::History => KEEP,
            Self::Three => 3,
            Self::Previous => 1,
        }
    }

    const fn unrun(self) -> usize {
        match self {
            Self::History | Self::Three => KEEP_UNRUN_PER_REPOSITORY,
            Self::Previous => 1,
        }
    }
}

const GB: u64 = 1_000_000_000;

pub(super) fn short_below_free_bytes(total_bytes: u64) -> u64 {
    (total_bytes / 100 * 15).clamp(8 * GB, 25 * GB)
}

pub(super) fn cleanup_target_free_bytes(total_bytes: u64) -> u64 {
    (total_bytes / 100 * 20).clamp(10 * GB, 35 * GB)
}

pub(super) fn short_of_space(space: DiskSpace) -> bool {
    space.free_bytes < short_below_free_bytes(space.total_bytes)
}

pub(super) struct CleanupInputs<'a> {
    pub(super) images: &'a [ImageSummary],
    /// The IDs of the images Containers use, running or not.
    pub(super) in_use: &'a HashSet<String>,
    pub(super) runs: &'a [ImageRun],
    /// The names of the Cluster's Services; `None` when they can't be read.
    pub(super) service_names: Option<&'a BTreeSet<String>>,
    /// Unix seconds.
    pub(super) now: i64,
}

/// Images that may be versions a Service ran before its record began.
#[derive(Clone, Copy)]
enum MaybeRan {
    Newest {
        count: usize,
        /// Unix seconds.
        before: i64,
    },
    Any {
        /// Unix seconds.
        before: i64,
    },
}

impl MaybeRan {
    fn includes(self, earlier_ones: usize, tagged: Option<i64>) -> bool {
        let (before, count) = match self {
            Self::Newest { count, before } => (before, count),
            Self::Any { before } => (before, usize::MAX),
        };
        earlier_ones < count && tagged.is_none_or(|at| at <= before)
    }
}

/// How many versions a Service lacks before its first recorded run.
struct Unrecorded {
    versions: usize,
    previous_is_recorded: bool,
    /// Unix seconds.
    before: i64,
}

impl CleanupInputs<'_> {
    /// The retention tags of the images `keep` has no place for, oldest first.
    pub(super) fn surplus(&self, keep: Keep) -> Vec<String> {
        let retained = retained(self.images);
        let mut kept = HashSet::new();
        let mut services: HashMap<&str, Vec<Option<Unrecorded>>> = HashMap::new();
        for runs in self.recent_runs_by_service() {
            kept.extend(runs.iter().take(1 + keep.versions()).map(|run| &*run.image));
            let Some(newest) = runs.first() else { continue };
            for of_newest in retained.iter().filter(|held| held.image.id == newest.image) {
                services
                    .entry(of_newest.repository)
                    .or_default()
                    .push(unrecorded(&runs, keep));
            }
        }
        let maybe_ran: HashMap<&str, MaybeRan> = services
            .into_iter()
            .filter_map(|(repository, services)| Some((repository, maybe_ran(&services)?)))
            .collect();
        let mut last_ran: HashMap<&str, i64> = HashMap::new();
        for run in self.runs {
            let last = last_ran.entry(&run.image).or_insert(run.ran_at / 1000);
            *last = (run.ran_at / 1000).max(*last);
        }
        let mut surplus = Vec::new();
        let mut unrun: BTreeMap<&str, Vec<(Option<i64>, &str)>> = BTreeMap::new();
        for Retained {
            image,
            repository,
            tag,
        } in &retained
        {
            if image.containers != 0 || self.in_use.contains(&image.id) || kept.contains(&*image.id)
            {
                continue;
            }
            let maybe_any = maybe_ran
                .get(repository)
                .filter(|images| matches!(images, MaybeRan::Any { .. }));
            let here_since = image.last_tagged.map(|tagged| tagged.min(image.created));
            if maybe_any.is_some_and(|images| images.includes(0, here_since)) {
                continue;
            }
            match last_ran.get(&*image.id) {
                Some(at) => surplus.push((Some(*at), *tag)),
                None => unrun
                    .entry(repository)
                    .or_default()
                    .push((image.last_tagged, tag)),
            }
        }
        for (repository, mut images) in unrun {
            images.sort_by_key(|(tagged, _)| std::cmp::Reverse(*tagged));
            let maybe_ran = maybe_ran.get(repository).copied();
            surplus.extend(self.surplus_unrun(repository, images, maybe_ran, keep));
        }
        surplus.sort();
        surplus.into_iter().map(|(_, tag)| tag.to_owned()).collect()
    }

    fn recent_runs_by_service(&self) -> Vec<Vec<&ImageRun>> {
        let present: HashSet<&str> = self.images.iter().map(|image| &*image.id).collect();
        let mut services: BTreeMap<&ServiceKey, Vec<&ImageRun>> = BTreeMap::new();
        for run in self.runs {
            if present.contains(&*run.image) && self.now - run.seen_at <= IDLE_SECONDS {
                services.entry(&run.service).or_default().push(run);
            }
        }
        services
            .into_values()
            .map(|mut runs| {
                runs.sort_by_key(|run| std::cmp::Reverse(run.ran_at));
                runs
            })
            .collect()
    }

    fn surplus_unrun<'t>(
        &self,
        repository: &str,
        newest_first: Vec<(Option<i64>, &'t str)>,
        maybe_ran: Option<MaybeRan>,
        keep: Keep,
    ) -> Vec<(Option<i64>, &'t str)> {
        let service_deleted = self.service_names.is_some_and(|names| {
            repository
                .strip_prefix(ployz_core::BUILD_REPOSITORY_PREFIX)
                .is_some_and(|name| !names.contains(name))
        });
        let mut earlier_ones = 0;
        newest_first
            .into_iter()
            .enumerate()
            .filter(|(at, (tagged, _))| {
                if maybe_ran.is_some_and(|images| images.includes(earlier_ones, *tagged)) {
                    earlier_ones += 1;
                    return false;
                }
                let idle = tagged.map(|at| self.now - at);
                let idle_a_week = idle.is_some_and(|idle| idle > IDLE_SECONDS);
                match keep {
                    _ if service_deleted => idle_a_week,
                    Keep::History => *at >= keep.unrun() && idle_a_week,
                    Keep::Three | Keep::Previous => {
                        *at >= keep.unrun() && idle.is_none_or(|idle| idle > HOLD_SECONDS)
                    }
                }
            })
            .map(|(_, image)| image)
            .collect()
    }
}

fn unrecorded(newest_first: &[&ImageRun], keep: Keep) -> Option<Unrecorded> {
    let (recorded_before, first) = newest_first
        .iter()
        .enumerate()
        .find(|(_, run)| run.after_gap)?;
    let versions = keep.versions().checked_sub(recorded_before)?;
    (versions > 0).then_some(Unrecorded {
        versions,
        previous_is_recorded: recorded_before > 0,
        before: first.ran_at / 1000,
    })
}

fn maybe_ran(services: &[Option<Unrecorded>]) -> Option<MaybeRan> {
    if let [only] = services
        && only.as_ref().is_none_or(|only| only.previous_is_recorded)
    {
        return only.as_ref().map(|only| MaybeRan::Newest {
            count: only.versions.max(KEEP_UNRUN_PER_REPOSITORY),
            before: only.before,
        });
    }
    services
        .iter()
        .flatten()
        .map(|service| service.before)
        .max()
        .map(|before| MaybeRan::Any { before })
}

struct Retained<'a> {
    image: &'a ImageSummary,
    repository: &'a str,
    tag: &'a str,
}

fn retained(images: &[ImageSummary]) -> Vec<Retained<'_>> {
    images
        .iter()
        .flat_map(|image| image.repo_tags.iter().map(move |tag| (image, tag)))
        .filter(|(_, tag)| ployz_core::retained_digest(tag).is_some())
        .filter_map(|(image, tag)| {
            Some(Retained {
                image,
                repository: tag.split_once(RETENTION_TAG)?.0,
                tag,
            })
        })
        .collect()
}

pub(super) enum SeenServices {
    Read(BTreeSet<ServiceKey>),
    UnreadSoAssumeAll,
}

impl MachineSpecStore {
    pub(super) async fn record_image_runs(&self, runs: Vec<ImageRun>) -> Result<(), Error> {
        self.write(move |connection| {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for run in runs {
                let newest: Option<i64> = transaction.query_row(
                    "SELECT MAX(ran_at) FROM image_runs WHERE namespace = ?1 AND service_id = ?2",
                    params![run.service.namespace.as_str(), run.service.service_id.as_str()],
                    |row| row.get(0),
                )?;
                let ran_at_even_if_clock_went_back = match newest {
                    Some(newest) if !run.after_gap => run.ran_at.max(newest + 1),
                    _ => run.ran_at,
                };
                transaction.execute(
                    "INSERT INTO image_runs (namespace, service_id, image, ran_at, after_gap, seen_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                     ON CONFLICT (namespace, service_id, image) DO UPDATE SET \
                     after_gap = after_gap AND ran_at = (SELECT MAX(newest.ran_at) FROM image_runs AS newest \
                         WHERE newest.namespace = excluded.namespace AND newest.service_id = excluded.service_id), \
                     ran_at = MAX(ran_at, excluded.ran_at), seen_at = MAX(seen_at, excluded.seen_at)",
                    params![
                        run.service.namespace.as_str(),
                        run.service.service_id.as_str(),
                        run.image,
                        ran_at_even_if_clock_went_back,
                        run.after_gap,
                        run.seen_at
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    pub(super) async fn mark_seen_and_list_runs(
        &self,
        seen: SeenServices,
        now: i64,
    ) -> Result<Vec<ImageRun>, Error> {
        self.write(move |connection| {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (seen, assume_all) = match seen {
                SeenServices::Read(seen) => (seen, false),
                SeenServices::UnreadSoAssumeAll => (BTreeSet::new(), true),
            };
            for service in seen {
                transaction.execute(
                    "UPDATE image_runs SET seen_at = ?3 WHERE namespace = ?1 AND service_id = ?2",
                    params![service.namespace.as_str(), service.service_id.as_str(), now],
                )?;
            }
            let runs = transaction
                .prepare("SELECT namespace, service_id, image, ran_at, after_gap, seen_at FROM image_runs")?
                .query_map([], |row| {
                    Ok((
                        (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .filter_map(|row| {
                    row.map(|((namespace, service_id), image, ran_at, after_gap, seen_at)| {
                        Some(ImageRun {
                            service: ServiceKey::new(
                                Namespace::parse(namespace).ok()?,
                                ServiceId::parse(service_id).ok()?,
                            ),
                            image,
                            ran_at,
                            after_gap,
                            seen_at: if assume_all { now } else { seen_at },
                        })
                    })
                    .transpose()
                })
                .collect::<Result<Vec<_>, _>>()?;
            transaction.commit()?;
            Ok(runs)
        })
        .await
    }

    pub(super) async fn forget_image_runs(&self, images: Vec<String>) -> Result<(), Error> {
        self.write(move |connection| {
            let transaction = connection.transaction()?;
            for image in images {
                transaction.execute("DELETE FROM image_runs WHERE image = ?1", [image])?;
            }
            transaction.commit()?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 100 * DAY;

    fn service(project: &str) -> ServiceKey {
        ServiceKey::new(
            Namespace::parse(project).unwrap(),
            ServiceId::parse("a".repeat(32)).unwrap(),
        )
    }

    fn image_in(repository: &str, label: &str, hours_ago: i64) -> ImageSummary {
        let hex = label
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        ImageSummary {
            id: label.to_owned(),
            repo_tags: vec![format!("{repository}:ployz-sha256-{hex:0<64}")],
            created: NOW - hours_ago * 60 * 60,
            size: 1,
            containers: 0,
            platforms: Vec::new(),
            last_tagged: Some(NOW - hours_ago * 60 * 60),
        }
    }

    fn image(label: &str, hours_ago: i64) -> ImageSummary {
        image_in("ployz-build/web", label, hours_ago)
    }

    fn run(project: &str, image: &str, hours_ago: i64) -> ImageRun {
        ImageRun {
            service: service(project),
            image: image.to_owned(),
            ran_at: (NOW - hours_ago * 60 * 60) * 1000,
            after_gap: false,
            seen_at: NOW,
        }
    }

    fn after_gap(run: ImageRun) -> ImageRun {
        ImageRun {
            after_gap: true,
            ..run
        }
    }

    fn surplus(
        images: &[ImageSummary],
        in_use: &[&str],
        runs: &[ImageRun],
        keep: Keep,
    ) -> Vec<String> {
        let inputs = CleanupInputs {
            images,
            in_use: &in_use.iter().map(|id| (*id).to_owned()).collect(),
            runs,
            service_names: None,
            now: NOW,
        };
        ids(images, &inputs.surplus(keep))
    }

    fn ids(images: &[ImageSummary], tags: &[String]) -> Vec<String> {
        tags.iter()
            .map(|tag| {
                images
                    .iter()
                    .find(|image| image.repo_tags.contains(tag))
                    .unwrap()
                    .id
                    .clone()
            })
            .collect()
    }

    #[test]
    fn a_service_keeps_the_running_version_and_ten_three_or_one_before_it() {
        let labels: Vec<String> = (0..14).map(|at| format!("v{at:02}")).collect();
        let images: Vec<_> = (0..)
            .zip(&labels)
            .map(|(hours, label)| image(label, hours))
            .collect();
        let runs: Vec<_> = (0..)
            .zip(&labels)
            .map(|(hours, label)| run("shop", label, hours))
            .collect();
        for (keep, first) in [(Keep::History, 11), (Keep::Three, 4), (Keep::Previous, 2)] {
            let mut expected = labels.split_at(first).1.to_vec();
            expected.reverse();
            assert_eq!(
                surplus(&images, &["v00"], &runs, keep),
                expected,
                "{keep:?}"
            );
        }
    }

    #[test]
    fn a_busy_project_never_takes_a_quiet_ones_version_of_the_same_service_name() {
        let mut images = vec![image("quiet-now", 900), image("quiet-before", 950)];
        let mut runs = vec![
            run("quiet", "quiet-now", 900),
            run("quiet", "quiet-before", 950),
        ];
        for hours in 0..40 {
            images.push(image(&format!("busy{hours}"), hours));
            runs.push(run("busy", &format!("busy{hours}"), hours));
        }
        let gone = surplus(&images, &["quiet-now", "busy0"], &runs, Keep::Previous);
        assert_eq!(gone.len(), 38);
        assert!(gone.iter().all(|id| id.starts_with("busy")), "{gone:?}");
    }

    #[test]
    fn failed_deploys_never_take_the_place_of_the_previous_version() {
        let mut images = vec![image("running", 50), image("previous", 60)];
        images.extend((2..20).map(|hours| image(&format!("failed{hours}"), hours)));
        let runs = [run("shop", "running", 50), run("shop", "previous", 60)];
        let gone = surplus(&images, &["running"], &runs, Keep::Previous);
        assert_eq!(gone.len(), 17);
        assert!(gone.iter().all(|id| id.starts_with("failed")), "{gone:?}");
        assert!(!gone.contains(&"failed2".to_owned()));
    }

    #[test]
    fn a_version_rolled_back_to_makes_the_one_it_replaced_the_previous() {
        let images = [image("a", 30), image("b", 20), image("c", 10)];
        let runs = [
            run("shop", "a", 1),
            run("shop", "b", 20),
            run("shop", "c", 10),
        ];
        assert_eq!(surplus(&images, &["a"], &runs, Keep::Previous), ["b"]);
    }

    #[test]
    fn versions_from_before_the_record_stay_while_one_may_be_a_previous_version() {
        let images = [
            image("shop-now", 10),
            image("blog-now", 500),
            image("before1", 11),
            image("before2", 12),
            image("before3", 13),
            image("before4", 600),
            image("new-build", 2),
            image("newer-build", 1),
        ];
        let in_use = ["shop-now", "blog-now"];
        let upgraded = [
            after_gap(run("shop", "shop-now", 10)),
            after_gap(run("blog", "blog-now", 500)),
        ];
        for keep in [Keep::History, Keep::Three] {
            assert!(surplus(&images, &in_use, &upgraded, keep).is_empty());
        }
        assert_eq!(
            surplus(&images, &in_use, &upgraded, Keep::Previous),
            ["new-build"]
        );

        let mut deployed = images.to_vec();
        deployed.extend([image("shop-new", 0), image("blog-new", 0)]);
        let runs = [
            &upgraded[..],
            &[run("shop", "shop-new", 0), run("blog", "blog-new", 0)],
        ]
        .concat();
        assert_eq!(
            surplus(&deployed, &["shop-new", "blog-new"], &runs, Keep::Previous),
            ["before4", "before3", "before2", "before1", "new-build"]
        );
    }

    #[test]
    fn a_service_alone_in_its_repository_keeps_its_newest_versions_from_before_the_record() {
        let images: Vec<_> = (0..20)
            .map(|days| image(&format!("v{days:02}"), 10 + days * 24))
            .collect();
        let runs = [run("shop", "v00", 10), after_gap(run("shop", "v01", 34))];
        let gone = |keep| surplus(&images, &["v00"], &runs, keep);
        assert_eq!(gone(Keep::History).last().unwrap(), "v11");
        assert_eq!(gone(Keep::Previous).last().unwrap(), "v03");
    }

    #[test]
    fn no_image_that_may_be_the_previous_version_goes_before_a_deploy_records_one() {
        let images = [
            image("running", 10),
            image("failed1", 11),
            image("failed2", 12),
            image("failed3", 13),
            image("previous", 900),
        ];
        let upgraded = after_gap(run("shop", "running", 10));
        for keep in [Keep::History, Keep::Three, Keep::Previous] {
            assert!(
                surplus(&images, &["running"], std::slice::from_ref(&upgraded), keep).is_empty()
            );
        }

        let mut shared = images.to_vec();
        shared.extend([image("blog2", 5), image("blog1", 6)]);
        for image in shared.iter_mut().filter(|image| image.id == "previous") {
            image.last_tagged = Some(NOW);
        }
        let runs = [
            upgraded,
            run("blog", "blog2", 5),
            run("blog", "blog1", 6),
            run("blog", "previous", 890),
        ];
        assert!(surplus(&shared, &["running", "blog2"], &runs, Keep::Previous).is_empty());
    }

    #[test]
    fn an_image_two_services_ran_stays_while_either_keeps_it() {
        let images = [image("shared", 90), image("a", 2), image("b", 1)];
        let runs = [
            run("shop", "shared", 90),
            run("shop", "a", 2),
            run("shop", "b", 1),
            run("blog", "shared", 80),
        ];
        assert!(surplus(&images, &["b"], &runs, Keep::Previous).is_empty());
    }

    #[test]
    fn a_deleted_services_images_go_after_a_week_without_it() {
        let images = [image("now", 900), image("before", 950), image("unrun", 980)];
        let gone = |days| {
            let runs = [run("shop", "now", 900), run("shop", "before", 950)].map(|run| ImageRun {
                seen_at: NOW - days * DAY - 1,
                ..run
            });
            let inputs = CleanupInputs {
                images: &images,
                in_use: &HashSet::new(),
                runs: &runs,
                service_names: Some(&BTreeSet::from(["api".to_owned()])),
                now: NOW,
            };
            ids(&images, &inputs.surplus(Keep::History))
        };
        assert_eq!(gone(6), ["unrun"]);
        assert_eq!(gone(7), ["unrun", "before", "now"]);
    }

    #[test]
    fn a_build_that_never_ran_stays_an_hour_however_short_of_space() {
        let images: Vec<_> = (0..5)
            .map(|hours| image(&format!("b{hours}"), hours))
            .collect();
        assert_eq!(
            surplus(&images, &[], &[], Keep::Previous),
            ["b4", "b3", "b2"]
        );
        assert!(surplus(&images, &[], &[], Keep::History).is_empty());
    }

    #[test]
    fn images_ployz_did_not_name_and_images_in_use_are_never_chosen() {
        let named = |label: &str, tag: String| ImageSummary {
            repo_tags: vec![tag],
            ..image(label, 2000)
        };
        let mut images = vec![
            named("staging", "ployz-build/web:ployz-sha256-staging".into()),
            named(
                "short",
                format!("ployz-build/web:ployz-sha256-{}", "a".repeat(63)),
            ),
            named(
                "upper",
                format!("ployz-build/web:ployz-sha256-{}", "A".repeat(64)),
            ),
            named("user", "postgres:18".into()),
            image("in-use", 2000),
            ImageSummary {
                containers: 1,
                ..image("counted", 2000)
            },
            ImageSummary {
                containers: -1,
                ..image("uncounted", 2000)
            },
        ];
        images.extend((0..3).map(|at| image(&format!("newer{at}"), 0)));
        for keep in [Keep::History, Keep::Three, Keep::Previous] {
            assert!(
                surplus(&images, &["in-use"], &[], keep).is_empty(),
                "{keep:?}"
            );
        }
    }

    #[test]
    fn a_disk_is_short_below_fifteen_percent_within_eight_and_twenty_five_gigabytes() {
        for (total, low, high) in [(40, 8, 10), (100, 15, 20), (500, 25, 35)] {
            assert_eq!(short_below_free_bytes(total * GB), low * GB);
            assert_eq!(cleanup_target_free_bytes(total * GB), high * GB);
        }
    }

    async fn store() -> MachineSpecStore {
        let root = std::env::temp_dir().join(format!(
            "ployzd-image-runs-{}",
            ployz_core::MachineId::random()
        ));
        MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_run_keeps_its_gap_until_the_service_runs_something_else() {
        let store = store().await;
        let gaps = || async {
            let mut runs = store
                .mark_seen_and_list_runs(SeenServices::UnreadSoAssumeAll, NOW)
                .await
                .unwrap();
            runs.sort_by_key(|run| run.ran_at);
            runs.into_iter()
                .map(|run| (run.image, run.after_gap))
                .collect::<Vec<_>>()
        };
        let record = |run| store.record_image_runs(vec![run]);
        record(after_gap(run("shop", "a", 9))).await.unwrap();
        record(run("shop", "a", 8)).await.unwrap();
        assert_eq!(gaps().await, [("a".to_owned(), true)]);
        record(run("shop", "b", 7)).await.unwrap();
        assert_eq!(
            gaps().await,
            [("a".to_owned(), true), ("b".to_owned(), false)]
        );
        record(run("shop", "a", 6)).await.unwrap();
        assert_eq!(
            gaps().await,
            [("b".to_owned(), false), ("a".to_owned(), false)]
        );
    }

    #[tokio::test]
    async fn runs_keep_their_order_when_the_clock_goes_back() {
        let store = store().await;
        for (image, hours_ago) in [("a", 2), ("b", 1), ("c", 9), ("d", 8)] {
            store
                .record_image_runs(vec![run("shop", image, hours_ago)])
                .await
                .unwrap();
        }
        let runs = store
            .mark_seen_and_list_runs(SeenServices::UnreadSoAssumeAll, NOW)
            .await
            .unwrap();
        let images = ["a", "b", "c", "d"].map(|label| image(label, 3));
        assert_eq!(surplus(&images, &["d"], &runs, Keep::Previous), ["a", "b"]);
    }

    #[tokio::test]
    async fn only_services_still_in_the_cluster_count_as_seen() {
        let store = store().await;
        let old = NOW - 30 * DAY;
        let stale = |project: &str| ImageRun {
            seen_at: old,
            ..run(project, "a", 9)
        };
        store
            .record_image_runs(vec![stale("shop"), stale("blog")])
            .await
            .unwrap();
        let unread = store
            .mark_seen_and_list_runs(SeenServices::UnreadSoAssumeAll, NOW)
            .await
            .unwrap();
        assert!(unread.iter().all(|run| run.seen_at == NOW));
        let runs = store
            .mark_seen_and_list_runs(SeenServices::Read(BTreeSet::from([service("shop")])), NOW)
            .await
            .unwrap();
        let seen: BTreeMap<_, _> = runs
            .into_iter()
            .map(|run| (run.service.namespace.to_string(), run.seen_at))
            .collect();
        assert_eq!(
            seen,
            BTreeMap::from([("blog".to_owned(), old), ("shop".to_owned(), NOW)])
        );
    }
}
