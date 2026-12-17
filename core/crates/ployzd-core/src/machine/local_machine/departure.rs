//! Departure: Leave, a member's Forget, and what each does with this Machine's storage.

use ployz_core::{
    ForgetRequest, Forgotten, LeaveRequest, Left, LeftPhase, LocalMachinePhase, RpcError,
    RpcErrorCode, StorageDeparture,
    authority::{AuthorityRefusal, Purpose, RemovalFacts, removal},
};

use crate::machine::{LocalMachineRecord, RecordOwner, store::PreparedReset};

use super::{Error, LocalMachine, Scope};

impl LocalMachine {
    /// Commit a signed, permanent withdrawal under the membership turn.
    ///
    /// # Errors
    /// Refuses unapproved removals, an unavailable directory or a failed local commit.
    pub async fn forget(&self, request: ForgetRequest) -> Result<Forgotten, Error> {
        self.admit_removal(self.scope_now()?, &request).await?;
        self.finish_members(move |local| async move {
            local.admit_removal(local.scope(), &request).await?;
            let now = local.record().now();
            if now.id == request.machine_id {
                return Ok(Forgotten::Refused {
                    error: refusal(
                        RpcErrorCode::InvalidArgument,
                        "this is the Machine itself; send Leave to it instead",
                    ),
                    now,
                });
            }
            let record = local.record();
            record.require_participating()?;
            if !record.removes_member(request.machine_id, None) {
                let bound = record
                    .assignments()
                    .iter()
                    .chain(record.conflicts())
                    .find(|row| row.id == request.machine_id);
                let target = crate::machine::RemovedMember {
                    id: request.machine_id,
                    public_key: match bound {
                        Some(row) => Some(row.public_key),
                        None => local.joining_key(request.machine_id).await?,
                    },
                };
                local.withdraw(target).await?;
            }
            Ok(Forgotten::Forgotten)
        })
        .await
    }

    async fn admit_removal(&self, scope: Scope, request: &ForgetRequest) -> Result<(), Error> {
        if let Scope::Full(_) = scope {
            return Ok(());
        }
        let approval =
            request
                .approval
                .as_ref()
                .ok_or(Error::RemovalRefused(AuthorityRefusal::Unsigned {
                    purpose: Purpose::Workflow,
                }))?;
        let clock = self.approval_clock(approval).await?;
        let facts = RemovalFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            now: clock.now,
        };
        let approver =
            removal::verify(approval, request.machine_id, &facts).map_err(Error::RemovalRefused)?;
        tracing::info!(%approver, machine = %request.machine_id, "Server removal approved");
        Ok(())
    }

    /// Leave the Cluster: clean managed containers, depart storage, persist the
    /// reset, and restart the
    /// daemon into the reset. Once admitted, the leave continues if the caller
    /// disconnects. A resend on a Machine already resetting repeats the cleanup.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Upgrade`] when the upgrade receipt cannot be read,
    /// [`Error::Cleanup`] when managed container removal fails,
    /// [`Error::RecordOwner`] when the record owner has stopped,
    /// [`Error::Store`] when reset cannot be prepared or committed, and
    /// [`Error::OperationTask`] if the admitted operation task fails.
    pub async fn leave(&self, _: LeaveRequest) -> Result<Left, Error> {
        self.depart(StorageExit::Depart).await
    }

    async fn depart(&self, exit: StorageExit) -> Result<Left, Error> {
        if self.record().phase() == LocalMachinePhase::Uninitialized {
            return Ok(Left::Left {
                phase: LeftPhase::Uninitialized,
                reset_warning: None,
            });
        }
        match crate::installer::upgrade::latest(self.owner.data_dir(), self.owner.run_dir()).await {
            Ok(Some(attempt)) if !attempt.is_terminal() => {
                return Ok(Left::Refused {
                    error: refusal(
                        RpcErrorCode::Conflict,
                        "an upgrade is running on this Machine; resend Leave once it finishes",
                    ),
                    now: self.record().now(),
                });
            }
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
        self.finish_mutation(move |local| async move { local.leave_admitted(exit).await })
            .await
    }

    async fn leave_admitted(&self, exit: StorageExit) -> Result<Left, Error> {
        // Read before the reset empties the journal.
        let still_listed = still_listed(&self.record());
        self.depart_admitted(exit).await?;
        Ok(leave_response(&self.owner, still_listed))
    }

    /// Reset this Machine: its Containers, its storage, then its phase. Any failure
    /// leaves it Participating.
    async fn depart_admitted(&self, exit: StorageExit) -> Result<(), Error> {
        let prepared_reset = self
            .owner
            .mutate(|store| {
                if store.record().phase() == LocalMachinePhase::Resetting {
                    Ok(None)
                } else {
                    store.prepare_reset().map(Some)
                }
            })
            .await??;
        // A resend on a Machine already resetting leaves it leaving whatever happens.
        let began_reset = prepared_reset.is_some();
        let departed = self.clear_out(prepared_reset, exit).await;
        if departed.is_err()
            && began_reset
            && let Some(containers) = &self.containers
        {
            containers.lifecycle().departure_failed();
        }
        departed
    }

    /// Remove every managed Container, depart storage and commit the reset.
    async fn clear_out(
        &self,
        prepared_reset: Option<PreparedReset>,
        exit: StorageExit,
    ) -> Result<(), Error> {
        if let Some(containers) = &self.containers
            && let Err(error) = containers.lifecycle().remove_all_managed().await
        {
            return Err(Error::Cleanup(ployz_core::error_chain::inline(&error)));
        }
        self.depart_storage(exit).await?;
        if let Some(prepared_reset) = prepared_reset {
            self.owner
                .mutate(move |store| prepared_reset.commit(store))
                .await??;
        }
        Ok(())
    }

    /// Demote every root through the plugin, make Docker forget each demoted name, then
    /// forget every Volume floor, so a lane from a new cluster starts at any `gen`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Cleanup`] when the plugin cannot demote, a Volume's copy would not
    /// stop or its demote failed, or Docker keeps a name.
    pub(super) async fn depart_storage(&self, exit: StorageExit) -> Result<(), Error> {
        let Some(containers) = &self.containers else {
            if self.without_docker_or_volume_plugin {
                return Ok(());
            }
            return Err(Error::Cleanup(
                "ployzd can't reach Docker, so this Server's Volumes can't be sealed; start Docker or fix DOCKER_HOST, restart ployzd and retry"
                    .into(),
            ));
        };
        let departure: StorageDeparture = self
            .plugin
            .call(exit.route(), &())
            .await
            .map_err(|error| Error::Cleanup(format!("storage departure failed: {error}")))?;
        // A retry answers only what it changes, so the demoted are forgotten now even
        // when a stuck Volume or another kept name fails this departure.
        let mut left = Vec::new();
        for name in &departure.demoted {
            if let Err(error) = containers.volumes().forget_volume(name).await {
                left.push(format!("Docker kept Volume {name}: {error}"));
            }
        }
        left.extend(
            departure
                .stuck
                .iter()
                .map(|name| format!("Volume {name} did not stop copying")),
        );
        left.extend(
            departure
                .failed
                .iter()
                .map(|failed| format!("Volume {} did not depart: {}", failed.name, failed.reason)),
        );
        if !left.is_empty() {
            return Err(Error::Cleanup(format!(
                "{}; retry the departure",
                left.join("; ")
            )));
        }
        containers
            .lifecycle()
            .clear_floors()
            .await
            .map_err(|error| {
                Error::Cleanup(format!(
                    "the Volume floors stayed: {}",
                    ployz_core::error_chain::inline(&error)
                ))
            })
    }
}

/// What a departure does with this Machine's mirrors: a leave destroys those a writer
/// elsewhere holds; a fresh install keeps every copy.
#[derive(Clone, Copy)]
pub(super) enum StorageExit {
    Depart,
    KeepEveryCopy,
}

impl StorageExit {
    fn route(self) -> &'static str {
        match self {
            Self::Depart => "Storage.Demote",
            Self::KeepEveryCopy => "Storage.Seal",
        }
    }
}

/// Why the old Cluster may still list this Machine: no withdrawal of it arrived and its
/// record names other Servers. A withdrawal empties its assignments, and a Server alone
/// names no one else, so both reset without a warning.
fn still_listed(record: &LocalMachineRecord) -> Option<String> {
    let own = record.id();
    let others: Vec<&str> = record
        .assignments()
        .iter()
        .filter(|row| row.id != own)
        .map(|row| row.name.as_str())
        .collect();
    (!others.is_empty()).then(|| {
        format!(
            "no removal of it had arrived, and it still listed {}",
            others.join(", ")
        )
    })
}

fn leave_response(owner: &RecordOwner, reset_warning: Option<String>) -> Left {
    owner.request_restart();
    Left::Left {
        phase: LeftPhase::Resetting,
        reset_warning,
    }
}

fn refusal(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError::new(code, message)
}

#[cfg(test)]
#[path = "departure_tests.rs"]
mod departure_tests;
