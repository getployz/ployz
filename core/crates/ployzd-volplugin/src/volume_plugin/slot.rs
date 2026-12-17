//! The verbs on a Volume's slot and root datasets that the copy, seed, departure and
//! storage routes share: the mirror root, the slot parent, parking a root in its slot, the
//! receive into a slot's copy, and the snapshot cleanup a slot or root needs.

use std::process::Stdio;

use crate::{
    dataset_layout::{DatasetLayout, MIRROR_MOUNT_ROOT},
    machine_pool::MachinePool,
};
use ployz_core::{RpcError, Snapshot};
use tokio::process::Command;

use super::{
    Dataset, VolumeName, VolumeStorage,
    marks::{Mark, Write},
    storage::HeldMutation,
    transfer::{Stop, ZfsChild},
};

/// The arguments of the `zfs receive` that fills a slot's copy `fs` bounded by `bound`:
/// unmounted and resumable. `readonly=on` is inherited from `<pool>/ployz-mirror`, so an
/// atomic `zfs rename` into `<pool>/ployz/<into>` inherits `readonly=off` without a
/// second ZFS call.
fn receive_args(fs: &str, bound: u64) -> Vec<String> {
    [
        "receive",
        "-u",
        "-s",
        "-o",
        &format!("refquota={bound}"),
        fs,
    ]
    .map(str::to_owned)
    .to_vec()
}

impl VolumeStorage {
    /// `<pool>/ployz-mirror`, the read-only parent every slot inherits from.
    pub(super) async fn ensure_mirror_root(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
    ) -> super::Result<()> {
        let mirror_root = DatasetLayout::of(pool).mirror_root();
        if datasets.iter().any(|dataset| dataset.name == mirror_root) {
            return Ok(());
        }
        self.zfs(&[
            "create",
            "-o",
            "canmount=off",
            "-o",
            &format!("mountpoint={MIRROR_MOUNT_ROOT}"),
            "-o",
            "readonly=on",
            &mirror_root,
        ])
        .await?;
        Ok(())
    }

    /// `root`, the unmounted parent of the Machine's writer roots, made when `datasets`
    /// lack it.
    pub(super) async fn ensure_root(&self, datasets: &[Dataset], root: &str) -> super::Result<()> {
        if datasets.iter().any(|dataset| dataset.name == root) {
            return Ok(());
        }
        self.create_root(root).await
    }

    /// `<pool>/ployz-fenced`, the read-only unmountable parent of every fenced root.
    pub(super) async fn ensure_fenced_parent(
        &self,
        datasets: &[Dataset],
        fenced_parent: &str,
    ) -> super::Result<()> {
        if datasets.iter().any(|dataset| dataset.name == fenced_parent) {
            return Ok(());
        }
        self.zfs(&[
            "create",
            "-o",
            "canmount=off",
            "-o",
            "mountpoint=none",
            "-o",
            "readonly=on",
            fenced_parent,
        ])
        .await?;
        Ok(())
    }

    /// A slot parent bounded by `refquota_bytes`, read-only like the mirror root it
    /// inherits from.
    pub(super) async fn create_slot(&self, parent: &str, refquota_bytes: u64) -> super::Result<()> {
        self.create_marked_slot(parent, refquota_bytes, &[]).await
    }

    /// [`Self::create_slot`] with `marks` set as ZFS makes the parent, so no parent of it
    /// is ever seen without them.
    pub(super) async fn create_marked_slot(
        &self,
        parent: &str,
        refquota_bytes: u64,
        marks: &[(Mark, String)],
    ) -> super::Result<()> {
        let mut args = [
            "create",
            "-o",
            "canmount=off",
            "-o",
            "readonly=on",
            "-o",
            &format!("refquota={refquota_bytes}"),
        ]
        .map(str::to_owned)
        .to_vec();
        for (mark, value) in marks {
            args.extend(["-o".to_owned(), format!("{mark}={value}")]);
        }
        args.push(parent.to_owned());
        self.zfs(&args.iter().map(String::as_str).collect::<Vec<_>>())
            .await?;
        Ok(())
    }

    /// Renames the unmounted writer root `root` into `name`'s slot, in the order a crash
    /// can be read back from: the mirror root, the slot parent (bounded like the root,
    /// unless `datasets` already hold one), the parent's `OldCopy` role, then the rename.
    ///
    /// A parent that already exists may hold another pull's target and record, which
    /// would read as the root's own once it lands there. Under admission, with no receive
    /// running and no copy in the slot, both go before the rename.
    pub(super) async fn park_root_in_slot(
        &self,
        _held: &HeldMutation,
        pool: &MachinePool,
        datasets: &[Dataset],
        name: &VolumeName,
        root: &Dataset,
    ) -> super::Result<()> {
        let layout = DatasetLayout::of(pool);
        self.ensure_mirror_root(pool, datasets).await?;
        let parent = layout.slot_parent(name);
        if Self::slot(datasets, pool, name).is_none() {
            self.create_slot(&parent, root.refquota).await?;
        } else {
            if self.receives.status(name).busy() {
                return Err(format!("Volume {name} is still receiving into its slot").into());
            }
            if Self::slot_fs(datasets, pool, name).is_some() {
                return Err(format!("Volume {name}'s slot already holds a copy").into());
            }
            self.marks(&parent)
                .apply(&[
                    Write::Inherit(Mark::Pull),
                    Write::Inherit(Mark::PullOrigin),
                    Write::Inherit(Mark::CopyStep),
                ])
                .await?;
        }
        self.zfs(&["rename", &root.name, &layout.slot_fs(name)])
            .await?;
        Ok(())
    }

    /// Starts the `zfs receive` of a slot's copy `fs`, reading `stdin`, as a child of the
    /// receive task `stop` belongs to.
    #[expect(
        clippy::disallowed_methods,
        reason = "a streaming receive in a receive task: RECEIVE_STALL bounds a pull's, restore's STALL a restore's, and stop kills any through ZfsChild"
    )]
    pub(super) fn spawn_receive(
        &self,
        fs: &str,
        bound: u64,
        stdin: Stdio,
        stop: &Stop,
    ) -> std::io::Result<ZfsChild> {
        ZfsChild::spawn(
            Command::new(&self.zfs)
                .args(receive_args(fs, bound))
                .stdin(stdin)
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
            stop,
        )
    }

    pub(super) async fn destroy_snapshots(
        &self,
        dataset: &str,
        snapshots: &[Snapshot],
    ) -> Result<(), RpcError> {
        for snapshot in snapshots {
            let named = format!("{dataset}@{}", snapshot.name);
            if let Err(error) = self.zfs(&["destroy", &named]).await {
                let held = self
                    .property(&named, "userrefs")
                    .await?
                    .is_some_and(|refs| refs != "0");
                if !held {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }
}
