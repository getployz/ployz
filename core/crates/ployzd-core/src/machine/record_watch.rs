//! Follow atomic replacements of the Machine record from a separate process.

use std::{
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

use ployz_core::{LocalMachinePhase, ManagementAddress};
use rustix::fs::inotify::{self, ReadFlags, WatchFlags};
use tokio::io::{Interest, unix::AsyncFd};

use super::{LocalMachineRecord, LocalMachineStore, StoreError, store, waypost::directory::FILE};

pub(super) struct RecordWatch(AsyncFd<OwnedFd>);

impl RecordWatch {
    pub(super) fn new(data: &Path) -> io::Result<Self> {
        let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
        inotify::add_watch(
            &fd,
            data,
            WatchFlags::CREATE
                | WatchFlags::MOVED_TO
                | WatchFlags::MOVED_FROM
                | WatchFlags::DELETE
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF
                | WatchFlags::CLOSE_WRITE,
        )?;
        Ok(Self(AsyncFd::new(fd)?))
    }

    pub(super) async fn changed(&self) -> io::Result<bool> {
        self.changed_if(|name| name == store::STATE_FILE_NAME.as_bytes() || name == FILE.as_bytes())
            .await
    }

    async fn changed_if(&self, matches: impl Fn(&[u8]) -> bool) -> io::Result<bool> {
        self.0
            .async_io(Interest::READABLE, |fd| {
                let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
                let mut events = inotify::Reader::new(fd, &mut buf);
                let mut changed = false;
                loop {
                    let event = events.next()?;
                    if event.events().intersects(
                        ReadFlags::IGNORED
                            | ReadFlags::MOVE_SELF
                            | ReadFlags::DELETE_SELF
                            | ReadFlags::UNMOUNT,
                    ) {
                        return Ok(false);
                    }
                    changed |= event.events().contains(ReadFlags::QUEUE_OVERFLOW)
                        || event
                            .file_name()
                            .is_some_and(|name| matches(name.to_bytes()));
                    if changed && events.is_buffer_empty() {
                        return Ok(true);
                    }
                }
            })
            .await
    }
}

impl LocalMachineRecord {
    /// A separate process can read refusals from the record alone. It needs
    /// the matching signed history before it can use any positive assignment.
    pub(crate) fn load_membership(&mut self, data: &Path) -> Result<(), StoreError> {
        let directory = self
            .read_directory(data)?
            .ok_or_else(|| io::Error::other("no committed Server directory"))?;
        self.apply_directory(&directory)
    }
}

impl LocalMachineStore {
    /// End a Volume pull if either Machine's identity changes, the source loses
    /// its pin or the plugin can no longer observe the committed record.
    pub async fn volume_source_disconnect(
        data: PathBuf,
        source: ManagementAddress,
    ) -> io::ErrorKind {
        let Ok(watch) = RecordWatch::new(&data) else {
            return io::ErrorKind::ConnectionAborted;
        };
        let mut pair = None;
        loop {
            let Ok(Some(mut record)) = Self::committed_record(&data) else {
                return io::ErrorKind::ConnectionAborted;
            };
            if record.load_membership(&data).is_err() {
                return io::ErrorKind::ConnectionAborted;
            }
            let Some(peer) = record.mesh_member_at(&source) else {
                return io::ErrorKind::PermissionDenied;
            };
            let current = (record.id(), peer);
            if record.phase() != LocalMachinePhase::Participating
                || pair.as_ref().is_some_and(|previous| previous != &current)
            {
                return io::ErrorKind::PermissionDenied;
            }
            pair = Some(current);
            if !matches!(watch.changed().await, Ok(true)) {
                return io::ErrorKind::ConnectionAborted;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{
        LocalMachine, RecordOwner, WaypostSecret,
        test_support::{ApprovingCluster, founder},
        waypost::{
            Grant,
            directory::{Directory, Fact, Withdrawal},
            key,
        },
    };
    use crate::volume_send::Recipients;
    use ployz_core::{RemovedMember, authority::Signed};
    use std::{net::IpAddr, time::Duration};

    #[tokio::test]
    async fn quarantine_stops_a_volume_pull_before_record_publication_and_send_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let mut store = founder(data, "entry");
        let mut cluster = ApprovingCluster::new(1);
        cluster.admitting = store.record().machine().unwrap().clone();
        cluster.sealing_key = crate::sealing_key::SealingKey::load(data).unwrap().unwrap();
        store.approve_device(cluster.device()).unwrap();
        let owner = RecordOwner::spawn(store).unwrap();
        let issue = |machine: &ployz_core::Machine| {
            let approval = Signed::sign(&cluster.approve(machine), &cluster.signer).unwrap();
            let grant =
                Grant::witness(cluster.admitting.id, approval, &key(&owner.record())).unwrap();
            Fact::Join(Box::new(grant))
        };
        let peer = |seed| {
            let mut machine = ApprovingCluster::new(seed).admitting;
            machine.subnet = "10.210.22.0/24".parse().unwrap();
            machine.waypost_key = WaypostSecret([seed; 32]).public_key();
            machine
        };
        let source = peer(22);
        let join = issue(&source);
        owner
            .mutate(move |store| store.commit_facts(vec![join]))
            .await
            .unwrap()
            .unwrap();

        let local = LocalMachine::new(owner.clone());
        let address = source.management_address();
        let own = owner.record().machine().unwrap().subnet;
        for (seed, subnet) in [(23, source.subnet), (24, own)] {
            let (_, mut send) = local
                .admission(IpAddr::V6(address.0))
                .await
                .unwrap()
                .unwrap();
            let mut pull = Box::pin(LocalMachineStore::volume_source_disconnect(
                data.to_owned(),
                address,
            ));
            assert!(futures_util::poll!(&mut send).is_pending());
            assert!(futures_util::poll!(&mut pull).is_pending());

            let mut rival = peer(seed);
            rival.subnet = subnet;
            let record = owner.record();
            let resolution = Withdrawal::issue(
                &record,
                RemovedMember {
                    id: rival.id,
                    public_key: Some(rival.public_key),
                },
            )
            .unwrap();
            let mut disputed = Directory::clone(&record.history);
            disputed.push(issue(&rival)).unwrap();
            disputed.write(data, &record).unwrap();
            let stopped = tokio::time::timeout(Duration::from_secs(3), pull).await;
            assert!(owner.record().accepts_machine(&source));
            owner
                .mutate(move |store| store.replace_directory(&disputed))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (stopped.ok(), futures_util::poll!(&mut send)),
                (
                    Some(io::ErrorKind::PermissionDenied),
                    std::task::Poll::Ready(io::ErrorKind::PermissionDenied)
                )
            );

            assert!(
                local
                    .admission(IpAddr::V6(address.0))
                    .await
                    .unwrap()
                    .is_none()
            );

            owner
                .mutate(move |store| store.commit_facts(vec![Fact::Deny(resolution)]))
                .await
                .unwrap()
                .unwrap();
        }
    }
}
