//! Follow atomic replacements of the Machine record from a separate process.

use std::{
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

use ployz_core::{LocalMachinePhase, ManagementAddress};
use rustix::fs::inotify::{self, ReadFlags, WatchFlags};
use tokio::io::{Interest, unix::AsyncFd};

use super::{LocalMachineRecord, LocalMachineStore, StoreError, store, waypost::JOURNAL};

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

    fn volume(data: &Path) -> io::Result<Self> {
        let watch = Self::new(data)?;
        // SQLite keeps the WAL open across commits. A reader can itself close
        // a writable handle, so watching CLOSE_WRITE here would wake us again.
        inotify::add_watch(
            watch.0.get_ref(),
            data.join(JOURNAL),
            WatchFlags::MODIFY
                | WatchFlags::MOVED_TO
                | WatchFlags::MOVED_FROM
                | WatchFlags::DELETE
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF,
        )?;
        Ok(watch)
    }

    /// The daemon and Waypost wake from the same commit. Arm the watch before
    /// checking for the listener so neither startup order loses the wake.
    pub(super) async fn wait_for_file(path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let file = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let watch = Self::new(parent)?;
        while !path.try_exists()?
            && watch
                .changed_if(|name| name == file.as_encoded_bytes())
                .await?
        {}
        Ok(())
    }

    pub(super) async fn changed(&self) -> io::Result<bool> {
        self.changed_if(|name| {
            name == store::STATE_FILE_NAME.as_bytes()
                || matches!(name, b"owners.db" | b"owners.db-wal")
        })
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
    /// the matching journal before it can use any positive assignment.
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
        let Ok(watch) = RecordWatch::volume(&data) else {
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
            // The final WAL write can wake us before SQLite publishes its commit.
            // Recheck even if the writer then goes idle and the daemon is down.
            if let Ok(changed) =
                tokio::time::timeout(std::time::Duration::from_secs(1), watch.changed()).await
                && !matches!(changed, Ok(true))
            {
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
            admission_socket,
            directory::{anchor, withdrawal},
            serve_test_directory,
        },
    };
    use crate::volume_send::Recipients;
    use std::{net::IpAddr, time::Duration};
    use waypost::local;

    #[tokio::test]
    async fn quarantine_stops_a_volume_pull_before_record_publication_and_send_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = RecordOwner::spawn(founder(data, "entry")).unwrap();
        let _server = serve_test_directory(&owner);
        let socket = admission_socket(owner.run_dir());
        let peer = |seed| {
            let mut machine = ApprovingCluster::new(seed).admitting;
            machine.subnet = "10.210.22.0/24".parse().unwrap();
            machine.waypost_key = WaypostSecret([seed; 32]).public_key();
            machine
        };
        let source = peer(22);
        let first = local::admitted(&socket, None).await.unwrap();
        let admitted = local::commit(
            &socket,
            first.revision,
            vec![anchor(&(&source).into()).unwrap()],
        )
        .await
        .unwrap();
        let mut revision = admitted.revision;
        owner
            .mutate(move |store| store.replace_directory(&admitted))
            .await
            .unwrap()
            .unwrap();

        let local = LocalMachine::new(owner.clone());
        let address = source.management_address();
        let own = owner.record().machine().unwrap().subnet;
        for (seed, subnet) in [(23, source.subnet), (24, own)] {
            let mut send = local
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
            let disputed =
                local::commit(&socket, revision, vec![anchor(&(&rival).into()).unwrap()])
                    .await
                    .unwrap();
            revision = disputed.revision;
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

            let restored = local::commit(&socket, revision, vec![withdrawal(rival.id)])
                .await
                .unwrap();
            revision = restored.revision;
            owner
                .mutate(move |store| store.replace_directory(&restored))
                .await
                .unwrap()
                .unwrap();
        }
    }
}
