//! Which Servers hold each image as one Deploy's peer pulls see them, and which of them
//! serves the next pull.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use ployz_core::{ImageDigest, MachineId, MachineImages, MachineObservation, RuntimeView};
use tokio::sync::{Notify, OnceCell};

/// How many peer pulls one holder serves at once. A Deploy's pulls start together, so
/// with one early holder the first wave takes its slots and the rest wait for the next
/// free holder, which includes each destination that finished: the holders grow
/// 1, 3, 9, 27, 81 rather than every destination reading the first one.
const PULLS_PER_HOLDER: usize = 2;

/// Where a pull looked for a peer that holds its image.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Looked {
    Everywhere,
    ByHints,
}

type StoreQuery = (String, Option<String>);

/// Each answering Machine's image store, listed once for one image.
pub(super) type Stores = OnceCell<Vec<(MachineId, MachineImages)>>;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PinnedImage {
    host: String,
    repository: String,
    digest: ImageDigest,
}

pub(super) fn pinned(image: &str) -> Option<PinnedImage> {
    let named = ployz_core::registry_image(image).ok()?;
    Some(PinnedImage {
        host: named.host,
        repository: named.repository,
        digest: named.digest?,
    })
}

#[derive(Clone, Debug, Default)]
pub struct ImageHints {
    rows: Option<BTreeMap<PinnedImage, BTreeSet<MachineId>>>,
    live: BTreeMap<PinnedImage, BTreeSet<MachineId>>,
}

impl ImageHints {
    #[must_use]
    pub fn unread() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn of(view: &RuntimeView) -> Self {
        let mut hints = BTreeMap::<_, BTreeSet<_>>::new();
        for container in view.containers() {
            if let Some(image) = pinned(&container.resolved_spec.container.image) {
                hints.entry(image).or_default().insert(container.machine_id);
            }
        }
        Self {
            rows: Some(hints),
            live: BTreeMap::new(),
        }
    }

    pub fn extend_live_containers<'a>(
        &mut self,
        containers: impl IntoIterator<Item = &'a ployz_core::ContainerObservation>,
    ) {
        for container in containers {
            if let Some(image) = pinned(&container.resolved_spec.container.image) {
                self.live
                    .entry(image.clone())
                    .or_default()
                    .insert(container.machine_id);
                if let Some(rows) = &mut self.rows {
                    rows.entry(image).or_default().insert(container.machine_id);
                }
            }
        }
    }

    /// True only when a live container listing on `machine` proved it currently holds
    /// `image`.
    #[must_use]
    pub fn has_live_container(&self, machine: &MachineId, image: &str) -> bool {
        let Some(image) = pinned(image) else {
            return false;
        };
        self.live
            .get(&image)
            .is_some_and(|machines| machines.contains(machine))
    }

    #[cfg(test)]
    pub fn running(image: &str, machines: impl IntoIterator<Item = MachineId>) -> Self {
        let image = pinned(image).expect("a test hints a pinned image");
        Self {
            rows: Some(BTreeMap::from([(image, machines.into_iter().collect())])),
            live: BTreeMap::new(),
        }
    }

    pub(super) fn owners(&self, image: &PinnedImage) -> Option<BTreeSet<MachineId>> {
        self.rows
            .as_ref()
            .map(|hints| hints.get(image).cloned().unwrap_or_default())
    }
}

/// Each Deploy lists hinted stores per architecture and all stores once per image.
/// Both lookups share transfer slots and the destinations that have finished pulling.
#[derive(Default)]
pub struct ImageHolders {
    pub(super) machines: OnceCell<Vec<MachineObservation>>,
    pub(super) hints: ImageHints,
    stores: Mutex<BTreeMap<StoreQuery, Arc<Stores>>>,
    transfers: Mutex<BTreeMap<(String, String), Arc<Transfers>>>,
}

impl ImageHolders {
    #[must_use]
    pub fn hinted_by(hints: ImageHints) -> Self {
        Self {
            hints,
            ..Self::default()
        }
    }

    pub(super) fn stores(&self, image: &str, hinted_arch: Option<&str>) -> Arc<Stores> {
        self.stores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((image.to_owned(), hinted_arch.map(str::to_owned)))
            .or_default()
            .clone()
    }

    pub(super) fn sources(
        &self,
        image: &str,
        architecture: &str,
        lookup: Looked,
        listed: Vec<(MachineId, String)>,
    ) -> Sources {
        let transfers = self
            .transfers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((image.to_owned(), architecture.to_owned()))
            .or_default()
            .clone();
        Sources {
            lookup,
            listed,
            transfers,
        }
    }
}

#[derive(Default)]
struct Holder {
    serving: usize,
    absent: BTreeSet<Looked>,
    /// A late NotFound from before a successful pull cannot withdraw that copy.
    generation: u64,
}

#[derive(Default)]
struct State {
    holders: BTreeMap<MachineId, Holder>,
    acquired: Vec<(MachineId, String)>,
}

#[derive(Default)]
struct Transfers {
    state: Mutex<State>,
    changed: Notify,
}

impl Transfers {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Sources {
    lookup: Looked,
    listed: Vec<(MachineId, String)>,
    transfers: Arc<Transfers>,
}

impl Sources {
    #[cfg(test)]
    fn new(listed: Vec<(MachineId, String)>) -> Self {
        ImageHolders::default().sources("test", "amd64", Looked::Everywhere, listed)
    }

    /// A slot on the least busy holder other than `dest`, preferring the one that joined
    /// last, so the Servers that were holders before the Deploy aren't read first. Waits
    /// while every such holder is serving its limit. `None` when there is no such holder,
    /// so the destination's own pull policy decides.
    pub(super) async fn lend(&self, dest: &MachineId) -> Option<Lent<'_>> {
        loop {
            let changed = self.transfers.changed.notified();
            let mut changed = std::pin::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.transfers.lock();
                let (machine, platform) = self
                    .listed
                    .iter()
                    .chain(&state.acquired)
                    .rev()
                    .filter(|(machine, _)| machine != dest)
                    .filter(|(machine, _)| {
                        !state
                            .holders
                            .get(machine)
                            .is_some_and(|h| h.absent.contains(&self.lookup))
                    })
                    .min_by_key(|(machine, _)| {
                        state.holders.get(machine).map_or(0, |h| h.serving)
                    })?;
                let (machine, platform) = (*machine, platform.clone());
                let holder = state.holders.entry(machine).or_default();
                if holder.serving < PULLS_PER_HOLDER {
                    holder.serving += 1;
                    return Some(Lent {
                        transfers: &self.transfers,
                        lookup: self.lookup,
                        active: true,
                        machine,
                        platform,
                        dest: *dest,
                        generation: holder.generation,
                    });
                }
            }
            changed.await;
        }
    }
}

/// One pull lent a holder: the slot it holds there until the transfer is sent, and the
/// destination that joins the holders once its pull succeeds.
pub(super) struct Lent<'sources> {
    transfers: &'sources Transfers,
    active: bool,
    lookup: Looked,
    pub(super) machine: MachineId,
    pub(super) platform: String,
    dest: MachineId,
    generation: u64,
}

impl Lent<'_> {
    /// The destination reported every layer received, so the holder has nothing more to
    /// send and serves the next pull while the destination still writes the image.
    pub(super) fn sent(&mut self) {
        if self.active {
            self.active = false;
            if let Some(holder) = self.transfers.lock().holders.get_mut(&self.machine) {
                holder.serving -= 1;
            }
            self.transfers.changed.notify_waiters();
        }
    }

    pub(super) fn absent(self) {
        let mut state = self.transfers.lock();
        if let Some(holder) = state.holders.get_mut(&self.machine)
            && holder.generation == self.generation
        {
            holder.absent.insert(self.lookup);
        }
    }

    pub(super) fn served(self) {
        let mut state = self.transfers.lock();
        let holder = state.holders.entry(self.dest).or_default();
        holder.absent.clear();
        holder.generation += 1;
        if holder.generation == 1 {
            state.acquired.push((self.dest, self.platform.clone()));
        }
        drop(state);
        self.transfers.changed.notify_waiters();
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.sent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seed: u8) -> MachineId {
        MachineId::parse(format!("{seed:032x}")).unwrap()
    }

    #[tokio::test]
    async fn a_busy_holder_makes_pulls_from_either_lookup_wait_for_a_free_slot() {
        let founder = id(1);
        let listings = || vec![(founder, "linux/amd64".to_owned())];
        let deployment = ImageHolders::default();
        let hinted = deployment.sources("db", "amd64", Looked::ByHints, listings());
        let first = hinted.lend(&id(2)).await.unwrap();
        let second = hinted.lend(&id(3)).await.unwrap();
        assert_eq!((first.machine, second.machine), (founder, founder));

        let sources = deployment.sources("db", "amd64", Looked::Everywhere, listings());
        let (dest3, dest4) = (id(4), id(5));
        let mut third = std::pin::pin!(sources.lend(&dest3));
        let mut fourth = std::pin::pin!(sources.lend(&dest4));
        assert!(futures_util::poll!(third.as_mut()).is_pending());
        assert!(futures_util::poll!(fourth.as_mut()).is_pending());

        // A failed pull gives its slot back without making its destination a holder.
        drop(second);
        let std::task::Poll::Ready(Some(third)) = futures_util::poll!(third) else {
            panic!("a freed slot wakes a waiting pull");
        };
        assert_eq!(third.machine, founder);
        assert!(futures_util::poll!(fourth.as_mut()).is_pending());

        first.served();
        let std::task::Poll::Ready(Some(fourth)) = futures_util::poll!(fourth) else {
            panic!("a destination that pulled serves a waiting pull");
        };
        assert_eq!(
            fourth.machine,
            id(2),
            "the new holder serves before the busy founder"
        );
        assert_eq!(fourth.platform, "linux/amd64");
    }

    #[tokio::test]
    async fn a_sent_transfer_frees_its_slot_and_its_destination_joins_once_served() {
        let founder = id(1);
        let sources = Sources::new(vec![(founder, "linux/amd64".to_owned())]);
        let mut slow = sources.lend(&id(2)).await.unwrap();
        let _other = sources.lend(&id(3)).await.unwrap();
        let next_dest = id(4);
        let mut next = std::pin::pin!(sources.lend(&next_dest));
        assert!(futures_util::poll!(next.as_mut()).is_pending());

        slow.sent();
        let std::task::Poll::Ready(Some(next)) = futures_util::poll!(next) else {
            panic!("a sent transfer's slot serves a waiting pull");
        };
        assert_eq!(next.machine, founder);

        let after_dest = id(5);
        let mut after = std::pin::pin!(sources.lend(&after_dest));
        assert!(
            futures_util::poll!(after.as_mut()).is_pending(),
            "a destination still writing is no holder yet"
        );
        slow.served();
        let std::task::Poll::Ready(Some(after)) = futures_util::poll!(after) else {
            panic!("a destination that pulled serves a waiting pull, its slot long freed");
        };
        assert_eq!(after.machine, id(2));
    }

    #[tokio::test]
    async fn a_sent_transfer_that_then_fails_frees_no_second_slot() {
        let founder = id(1);
        let sources = Sources::new(vec![(founder, "linux/amd64".to_owned())]);
        let mut failed = sources.lend(&id(2)).await.unwrap();
        let _busy = sources.lend(&id(3)).await.unwrap();
        failed.sent();
        drop(failed);
        let _taken = sources.lend(&id(4)).await.unwrap();
        let waiting_dest = id(5);
        let mut waiting = std::pin::pin!(sources.lend(&waiting_dest));
        assert!(
            futures_util::poll!(waiting.as_mut()).is_pending(),
            "the founder serves two pulls, not three"
        );
    }

    #[tokio::test]
    async fn a_missing_image_rules_out_the_source_until_a_fresh_listing() {
        let (gone, kept) = (id(1), id(2));
        let sources = Sources::new(vec![
            (gone, "linux/amd64".to_owned()),
            (kept, "linux/amd64".to_owned()),
        ]);
        let first = sources.lend(&id(3)).await.unwrap();
        assert_eq!(first.machine, kept);
        let absent = sources.lend(&id(3)).await.unwrap();
        assert_eq!(absent.machine, gone);
        absent.absent();
        drop(first);
        for _ in 0..3 {
            assert_eq!(sources.lend(&id(3)).await.unwrap().machine, kept);
        }
        let deployment = ImageHolders::default();
        let listed = || vec![(gone, "linux/amd64".to_owned())];
        let hinted = deployment.sources("db", "amd64", Looked::ByHints, listed());
        hinted.lend(&id(3)).await.unwrap().absent();
        assert!(hinted.lend(&id(3)).await.is_none());
        let fresh = deployment.sources("db", "amd64", Looked::Everywhere, listed());
        assert_eq!(fresh.lend(&id(3)).await.unwrap().machine, gone);
    }

    #[tokio::test]
    async fn a_holder_that_answered_absent_serves_again_once_it_pulls_the_image() {
        let (founder, again) = (id(1), id(2));
        let sources = Sources::new(vec![
            (founder, "linux/amd64".to_owned()),
            (again, "linux/amd64".to_owned()),
        ]);
        let answered_absent = sources.lend(&id(10)).await.unwrap();
        let from_founder = sources.lend(&id(11)).await.unwrap();
        let outstanding = sources.lend(&id(12)).await.unwrap();
        assert_eq!(
            (
                answered_absent.machine,
                from_founder.machine,
                outstanding.machine
            ),
            (again, founder, again)
        );
        answered_absent.absent();
        let pulled_again = sources.lend(&again).await.unwrap();
        assert_eq!(pulled_again.machine, founder);
        pulled_again.served();
        // A late answer to the loan from before it pulled again.
        outstanding.absent();
        drop(from_founder);

        let mut lent = Vec::new();
        for dest in 20..24 {
            lent.push(sources.lend(&id(dest)).await.unwrap());
        }
        let from_again = lent.iter().filter(|lent| lent.machine == again).count();
        assert_eq!(
            from_again, 2,
            "it serves its full share, no more and no less"
        );
        let waiting_dest = id(24);
        let mut waiting = std::pin::pin!(sources.lend(&waiting_dest));
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
    }

    #[tokio::test]
    async fn a_pull_with_no_other_holder_is_left_to_the_destination() {
        assert!(Sources::new(Vec::new()).lend(&id(2)).await.is_none());
        let only = Sources::new(vec![(id(2), "linux/amd64".to_owned())]);
        assert!(only.lend(&id(2)).await.is_none());
    }

    #[test]
    fn replicated_row_hint_never_skips_pull_without_live_container() {
        let image = "ghcr.io/example/app@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let machine = id(1);
        let hints = ImageHints::running(image, [machine]);
        assert!(
            !hints.has_live_container(&machine, image),
            "replicated rows are peer hints only and must not skip PullImage"
        );
    }
}
