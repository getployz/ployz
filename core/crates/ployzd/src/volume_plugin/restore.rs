use std::{
    io,
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axum::{Json, body::Body, extract::State, http::HeaderMap};
use futures_util::TryStreamExt as _;
use ployz_core::{RpcError, SnapshotGuid, SwitchError};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::io::StreamReader;

use super::{
    VolumeName, VolumeStorage,
    marks::Mark,
    storage::Holds,
    transfer::{Busy, Stop, exited},
};
use crate::{
    dataset_layout::DatasetLayout,
    volume_copy::{BACKUP_RECEIVE_HEADER, BackupReceiveRequest},
    volume_send::begin::{self, READ_BOUND},
};

pub(super) async fn receive(
    State(storage): State<VolumeStorage>,
    headers: HeaderMap,
    body: Body,
) -> Json<Result<(), RpcError>> {
    let request = headers
        .get(BACKUP_RECEIVE_HEADER)
        .and_then(|value| serde_json::from_slice::<BackupReceiveRequest>(value.as_bytes()).ok());
    let Some(request) = request else {
        return Json(Err(RpcError::invalid_argument(format!(
            "a backup receive needs its {BACKUP_RECEIVE_HEADER} header"
        ))));
    };
    Json(storage.receive_backup(request, body).await)
}

impl VolumeStorage {
    async fn receive_backup(
        &self,
        request: BackupReceiveRequest,
        body: Body,
    ) -> Result<(), RpcError> {
        let into = VolumeName::try_from(&request.into)?;
        let refused = |message: String| SwitchError::Precondition.rpc_error(message);
        let (held, installation) = self.admit_mutation().await?;
        let pool = self.one_pool().await?;
        let datasets = self.datasets(&pool).await?;
        if Self::dataset(&datasets, &pool, &into)?.is_some() {
            return Err(refused(format!(
                "Volume {into} already exists on this Machine"
            )));
        }
        let Some(slot) = Self::slot(&datasets, &pool, &into) else {
            return Err(refused(format!("Volume {into} has no restore underway")));
        };
        let (parent, bound) = (slot.name.clone(), slot.refquota);
        let step = request.step.to_string();
        if self.receives.status(&into).busy() {
            return Err(refused(format!("Volume {into} is still receiving")));
        }
        let marks = self.marks(&parent);
        if marks.local(Mark::CopyStep).await?.as_ref() != Some(&step)
            || marks.local(Mark::BackupRestore).await?.as_ref() != Some(&step)
        {
            return Err(refused(format!(
                "Volume {into} holds another copy, so this restore can't land on it"
            )));
        }
        for mirrored in [Mark::MirrorHome, Mark::MirrorRequest, Mark::MirrorBaton] {
            if marks.local(mirrored).await?.is_some() {
                return Err(refused(format!(
                    "Volume {into} is a Mirror here, so this restore can't land on it"
                )));
            }
        }
        let Some(pulling) = marks.pull_target().await? else {
            return Err(refused(format!("Volume {into} has no restore underway")));
        };
        let fs = DatasetLayout::of(&pool).slot_fs(&into);
        let present = Self::slot_fs(&datasets, &pool, &into).is_some();
        if present && self.marks(&fs).local(Mark::Pulled).await?.is_some() {
            return Err(refused(format!(
                "Volume {into} holds a pulled copy, so this restore can't land on it"
            )));
        }
        match request.base {
            None if present => {
                if self.marks(&fs).is_set(Mark::ResumeToken).await? {
                    self.zfs(&["receive", "-A", &fs]).await?;
                }
                if Self::slot_fs(&self.datasets(&pool).await?, &pool, &into).is_some() {
                    self.destroy(&fs, Holds::Restoring).await?;
                }
            }
            None => {}
            Some(base) => {
                let newest = match present {
                    true => self.newest_snapshot(&fs).await?.map(|newest| newest.guid),
                    false => None,
                };
                if newest != Some(base) {
                    return Err(refused(format!(
                        "Volume {into} doesn't hold the backup this one builds on; restore it again from the start"
                    )));
                }
            }
        }
        let (sent, result) = tokio::sync::oneshot::channel();
        let storage = self.clone();
        let target = format!("{fs}@{}", request.snapshot);
        self.receives
            .spawn(&held, &into, &pulling, move |stop| async move {
                let received = storage
                    .receive_stream(
                        body,
                        (request.guid, request.base),
                        (&fs, &target),
                        bound,
                        &stop,
                    )
                    .await;
                let _ = sent.send(received.clone());
                received
            })
            .map_err(|Busy| refused(format!("Volume {into} is still receiving")))?;
        drop((held, installation));
        result
            .await
            .unwrap_or_else(|_| Err(format!("the receive into {into} ended without an answer")))
            .map_err(|failure| SwitchError::Precondition.rpc_error(failure))
    }

    async fn receive_stream(
        &self,
        body: Body,
        (guid, base): (SnapshotGuid, Option<SnapshotGuid>),
        (fs, target): (&str, &str),
        bound: u64,
        stop: &Stop,
    ) -> Result<(), String> {
        let mut stream = StreamReader::new(body.into_data_stream().map_err(io::Error::other));
        let record = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(format!("the restore into {fs} was stopped")),
            record = begin::read(&mut stream, guid.get(), READ_BOUND) => {
                record.map_err(|error| format!("the backup stream was refused: {error}"))?
            }
        };
        if record.base_guid().map(|from| from.get()) != base.map(SnapshotGuid::get) {
            return Err(
                "the backup stream builds on another snapshot than its manifest names".to_owned(),
            );
        }
        let mut receive = self
            .spawn_receive(target, bound, Stdio::piped(), stop)
            .map_err(|error| format!("could not run zfs receive: {error}"))?;
        let mut stdin = receive
            .child()
            .stdin
            .take()
            .expect("zfs receive stdin is piped");
        let start = tokio::time::Instant::now();
        let moved = AtomicU64::new(0);
        let exits = {
            let moved = &moved;
            let pipe = async move {
                stdin.write_all(record.bytes()).await?;
                let mut chunk = vec![0; 1 << 17];
                loop {
                    let read = stream.read(&mut chunk).await?;
                    if read == 0 {
                        return Ok::<_, io::Error>(());
                    }
                    stdin
                        .write_all(chunk.get(..read).unwrap_or_default())
                        .await?;
                    moved.store(millis_since(start), Ordering::Relaxed);
                }
            };
            let stalled = async {
                loop {
                    tokio::time::sleep(STALL / 10).await;
                    if millis_since(start).saturating_sub(moved.load(Ordering::Relaxed))
                        > millis(STALL)
                    {
                        return;
                    }
                }
            };
            let all = async { tokio::join!(pipe, exited(receive.child())) };
            tokio::select! {
                biased;
                () = stop.cancelled() => Err(None),
                () = stalled => Err(Some(STALL)),
                exits = all => Ok(exits),
            }
        };
        let (piped, received) = match exits {
            Ok(exits) => {
                receive.reap().await;
                exits
            }
            Err(None) => {
                receive.reap().await;
                return Err(format!("the restore into {fs} was stopped"));
            }
            Err(Some(stall)) => {
                drop(receive);
                return Err(format!(
                    "the restore into {fs} moved no data for {} minutes",
                    stall.as_secs() / 60
                ));
            }
        };
        piped.map_err(|error| format!("the backup stream into {fs} broke: {error}"))?;
        let (received, stderr) =
            received.map_err(|error| format!("zfs receive did not finish: {error}"))?;
        if !received.success() {
            return Err(format!(
                "zfs receive into {fs} failed: {}",
                super::transfer::without_resume_token(stderr.trim())
            ));
        }
        self.finish_copy(fs, bound)
            .await
            .map_err(|error| error.to_string())
    }
}

const STALL: Duration = Duration::from_secs(600);

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn millis_since(start: tokio::time::Instant) -> u64 {
    millis(start.elapsed())
}
