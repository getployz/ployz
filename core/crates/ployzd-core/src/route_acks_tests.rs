use std::{fs, io, sync::Arc, time::Duration};

use ployz_core::MachineId;
use rustix::fs::{CWD, Mode, mkfifoat};

use super::load_down;
use crate::corrosion::{
    AdminClient, Error as CorrosionError, MachineView, ReplicatedObservations, ViewedMachines,
};

#[tokio::test(start_paused = true)]
async fn membership_sample_times_out() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("paths.json");
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
    let writer = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let machines = MachineView::fixed(Some(Arc::new(ViewedMachines::new(
        ReplicatedObservations {
            observations: Vec::new(),
            incomplete_ids: Vec::new(),
        },
    ))));

    let local = MachineId::random();
    let admin = AdminClient::new(&path);
    let mut read = std::pin::pin!(load_down(&machines, &admin, &local));
    assert!(futures_util::poll!(&mut read).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    let result = futures_util::poll!(read);
    fs::remove_file(&path).unwrap();
    drop(writer);
    let std::task::Poll::Ready(Err(error)) = result else {
        panic!("a stalled path sample should time out");
    };
    assert!(matches!(error, CorrosionError::Io(error) if error.kind() == io::ErrorKind::TimedOut));
}
