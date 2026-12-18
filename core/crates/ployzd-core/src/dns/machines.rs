use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};

use ployz_core::{MachineId, ManagementAddress};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backoff::Doubling,
    corrosion::{
        AdminClient, Error as CorrosionError, IO_TIMEOUT, ReplicatedStore, RowEvent, Subscription,
        decode_machine_row,
    },
    route_acks::reported_down_at,
};

const RETRY: Duration = Duration::from_secs(1);

type Addresses = BTreeMap<MachineId, ManagementAddress>;

pub(super) struct MachineAddresses {
    latest: watch::Receiver<Option<Addresses>>,
}

impl MachineAddresses {
    pub(super) fn start(
        replicated: ReplicatedStore,
        refresh: Duration,
        shutdown: CancellationToken,
    ) -> Self {
        let (publish, latest) = watch::channel(None);
        tokio::spawn(async move {
            tokio::select! {
                () = shutdown.cancelled() => {}
                () = run(&replicated, &publish, refresh) => {}
            }
        });
        Self { latest }
    }

    pub(super) async fn load_down(
        &self,
        admin: &AdminClient,
        local: &MachineId,
    ) -> Result<BTreeSet<MachineId>, CorrosionError> {
        let states = admin.sample_membership().await?;
        let latest = self.latest.borrow();
        let addresses = latest.as_ref().ok_or_else(|| {
            CorrosionError::Io(io::Error::new(
                io::ErrorKind::NotConnected,
                "Internal DNS has not read the Machines yet",
            ))
        })?;
        Ok(reported_down_at(
            addresses
                .iter()
                .map(|(machine, address)| (*machine, *address)),
            local,
            &states,
        ))
    }
}

async fn run(
    replicated: &ReplicatedStore,
    publish: &watch::Sender<Option<Addresses>>,
    refresh: Duration,
) {
    let mut backoff = Doubling::between(RETRY, refresh);
    loop {
        let opening_deadline = Instant::now() + IO_TIMEOUT;
        match replicated.subscribe_machine_rows().await {
            Ok(rows) => {
                follow(
                    replicated,
                    rows,
                    publish,
                    refresh,
                    opening_deadline,
                    &mut backoff,
                )
                .await;
                tokio::time::sleep(backoff.take()).await;
            }
            Err(error) => {
                eprintln!(
                    "Internal DNS reads the Machines while it cannot subscribe to them: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                if let Some(read) = read(replicated).await {
                    replace_if_different(publish, read);
                }
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

enum Phase {
    Snapshot(Addresses),
    Live,
}

async fn follow(
    replicated: &ReplicatedStore,
    mut rows: Subscription,
    publish: &watch::Sender<Option<Addresses>>,
    refresh: Duration,
    opening_deadline: Instant,
    backoff: &mut Doubling,
) {
    let mut repair =
        tokio::time::interval_at(opening_deadline.min(Instant::now() + refresh), refresh);
    repair.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut phase = Phase::Snapshot(Addresses::new());
    loop {
        tokio::select! {
            biased;
            _ = repair.tick() => {
                if let Phase::Snapshot(_) = phase {
                    eprintln!("Internal DNS resubscribes to the Machines: their snapshot stalled");
                    break;
                }
                if let Some(read) = read(replicated).await
                    && publish.borrow().as_ref() != Some(&read)
                {
                    drop(rows);
                    publish.send_replace(Some(read));
                    eprintln!(
                        "Internal DNS resubscribes to the Machines: a direct read disagreed with the subscription"
                    );
                    return;
                }
            }
            event = rows.next_row_event() => {
                let snapshot = match event.and_then(|event| fold(event, &mut phase, publish)) {
                    Ok(Folded::SnapshotEnded(snapshot)) => snapshot,
                    Ok(Folded::Applied) => continue,
                    Err(error) => {
                        eprintln!(
                            "Internal DNS keeps its last Machine addresses and resubscribes: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        break;
                    }
                };
                let Some(read) = read(replicated).await else {
                    return;
                };
                if read != snapshot {
                    drop(rows);
                    replace_if_different(publish, read);
                    eprintln!(
                        "Internal DNS resubscribes to the Machines: their snapshot disagreed with a direct read"
                    );
                    return;
                }
                replace_if_different(publish, read);
                repair.reset();
                backoff.reset();
            }
        }
    }
    drop(rows);
    if let Some(read) = read(replicated).await {
        replace_if_different(publish, read);
    }
}

enum Folded {
    Applied,
    SnapshotEnded(Addresses),
}

fn fold(
    event: RowEvent,
    phase: &mut Phase,
    publish: &watch::Sender<Option<Addresses>>,
) -> Result<Folded, CorrosionError> {
    match (event, &mut *phase) {
        (RowEvent::SnapshotBegan(columns), _) => {
            if columns != ["id", "info"] {
                return Err(CorrosionError::Protocol(
                    "unexpected Machine subscription columns".into(),
                ));
            }
            *phase = Phase::Snapshot(Addresses::new());
        }
        (RowEvent::SnapshotRow(cells), Phase::Snapshot(staged)) => {
            if let (machine, Some(row)) = decode_machine_row(&cells)? {
                staged.insert(machine, row.management_address());
            }
        }
        (RowEvent::SnapshotEnded, Phase::Snapshot(staged)) => {
            let snapshot = std::mem::take(staged);
            *phase = Phase::Live;
            return Ok(Folded::SnapshotEnded(snapshot));
        }
        (RowEvent::Upsert(cells), Phase::Live) => {
            let (machine, row) = decode_machine_row(&cells)?;
            let address = row.map(|row| row.management_address());
            publish.send_if_modified(|current| {
                let Some(current) = current else {
                    return false;
                };
                match address {
                    Some(address) => current.insert(machine, address) != Some(address),
                    None => current.remove(&machine).is_some(),
                }
            });
        }
        (RowEvent::Delete(cells), Phase::Live) => {
            let (machine, _) = decode_machine_row(&cells)?;
            publish.send_if_modified(|current| {
                current
                    .as_mut()
                    .is_some_and(|current| current.remove(&machine).is_some())
            });
        }
        (RowEvent::SnapshotRow(_) | RowEvent::SnapshotEnded, Phase::Live)
        | (RowEvent::Upsert(_) | RowEvent::Delete(_), Phase::Snapshot(_)) => {
            return Err(CorrosionError::Protocol(
                "Machine subscription events arrived out of order".into(),
            ));
        }
    }
    Ok(Folded::Applied)
}

async fn read(replicated: &ReplicatedStore) -> Option<Addresses> {
    let machines = replicated
        .machines()
        .await
        .inspect_err(|error| {
            eprintln!(
                "failed to read the Machines for Internal DNS: {error}",
                error = ployz_core::error_chain::inline(error),
            );
        })
        .ok()?;
    Some(
        machines
            .observations
            .iter()
            .map(|machine| (machine.id, machine.management_address()))
            .collect(),
    )
}

fn replace_if_different(publish: &watch::Sender<Option<Addresses>>, addresses: Addresses) -> bool {
    publish.send_if_modified(|current| {
        if current.as_ref() == Some(&addresses) {
            return false;
        }
        *current = Some(addresses);
        true
    })
}

#[cfg(test)]
mod tests;
