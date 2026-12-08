//! The way back a Deploy refusal names for a Volume with no writer. The Machine that refused
//! reports only what it saw (`ployz_core::no_writer_observation`); this crate owns the
//! commands, so it adds them.

use ployz_core::{KnownCopy, MachineName, NoWriterCase, Operator, no_writer_observation};

#[must_use]
pub(crate) fn no_writer_message(
    name: &str,
    copies: &[KnownCopy],
    operator: Operator,
    trashed_on: Option<&MachineName>,
) -> String {
    let observed = no_writer_observation(name, copies);
    match (NoWriterCase::of(copies), operator, trashed_on) {
        (NoWriterCase::OneCopy(only), _, Some(trashed)) => format!(
            "{observed}. Its newest data may wait in a Server's Trash; check {trashed} first with ployz volume trash ls --server {trashed}, then each other Server. If {trashed}'s holds it, run ployz volume mirror rm {name} --on {only} --project <project> --env <environment> --confirm {name}, then deploy again. If another Server's holds it, restore it there with ployz volume trash restore ID --server <server>, then deploy again. Only if no Trash holds it, make the copy the writer: ployz volume restore {name} --from {only} --project <project> --env <environment>",
            only = only.machine
        ),
        (NoWriterCase::SeveralCopies, _, Some(trashed)) => format!(
            "{observed}. Its newest data may wait in a Server's Trash; check {trashed} first with ployz volume trash ls --server {trashed}, then each other Server. If {trashed}'s holds it, run ployz volume mirror rm {name} --on <server> --project <project> --env <environment> --confirm {name} for each copy, then deploy again. If another Server's holds it, restore it there with ployz volume trash restore ID --server <server>, then deploy again. Only if no Trash holds it, keep the newest copy, remove the others the same way, then run ployz volume restore {name} --from <server you kept> --project <project> --env <environment>"
        ),
        (NoWriterCase::WriterElsewhere(_), _, _) => observed,
        (NoWriterCase::MidMove, Operator::Cloud, _) => {
            format!("{observed}; ployz volume release {name} stops it")
        }
        (NoWriterCase::MidMove, Operator::Cli, _) => {
            format!("{observed}; stopping it needs Ployz Cloud")
        }
        (NoWriterCase::NoCopy, _, _) => format!(
            "{observed}. If a Server you removed still holds its data, add that Server back, then run ployz volume restore {name} --from <server>. If the data is gone, run ployz volume rm {name} --env <environment> to delete the Volume's record, then add it back with ployz volume add {name} --env <environment> --mount <service>:<path> and deploy"
        ),
        (NoWriterCase::OneCopy(only), Operator::Cloud, None) => format!(
            "{observed}. Make it the writer: ployz volume restore {name} --from {}",
            only.machine
        ),
        (NoWriterCase::OneCopy(only), Operator::Cli, None) => format!(
            "{observed}. Make it the writer: ployz volume restore {name} --from {}. {}",
            only.machine,
            start_over(name)
        ),
        // Copies carry no age, so the operator picks which one to keep. They carry no slot
        // role either, so no removal line is printed: run late, it could delete a live mirror.
        (NoWriterCase::SeveralCopies, Operator::Cloud, None) => format!(
            "{observed}. Restore needs a single copy: keep the newest, delete each other one from the Volume's page in Ployz Cloud, which shows whether it is a mirror or an old copy, then run ployz volume restore {name} --from <server you kept>"
        ),
        (NoWriterCase::SeveralCopies, Operator::Cli, None) => format!(
            "{observed}. Restore needs a single copy: keep the newest, remove each other Server from the Cluster with ployz server rm, then run ployz volume restore {name} --from <server you kept>. {}",
            start_over(name)
        ),
    }
}

/// The standalone way out that loses the data.
fn start_over(name: &str) -> String {
    format!(
        "To start over with an empty Volume instead, run ployz volume rm {name}, which deletes its data, then add it back with ployz volume add {name} --mount <service>:<path> and deploy"
    )
}

#[cfg(test)]
mod tests {
    use ployz_core::{CopyRole, MachineName};

    use super::*;

    fn name(machine: &str) -> MachineName {
        MachineName::parse(machine).unwrap()
    }

    fn copy(machine: &str, role: CopyRole) -> KnownCopy {
        KnownCopy {
            machine: name(machine),
            role,
        }
    }

    #[test]
    fn no_writer_message_restores_a_single_copy_and_mirrors_need_removing_first() {
        assert_eq!(
            no_writer_message(
                "data",
                &[copy("fsn-2", CopyRole::Slot)],
                Operator::Cloud,
                None
            ),
            "Volume data has no writer; fsn-2 holds its only copy. Make it the writer: ployz volume restore data --from fsn-2"
        );
        assert_eq!(
            no_writer_message(
                "data",
                &[
                    copy("fsn-2", CopyRole::Slot),
                    copy("hel-1", CopyRole::Slot),
                    copy("nbg-3", CopyRole::Slot),
                ],
                Operator::Cloud,
                None
            ),
            "Volume data has no writer; it is held as fsn-2 (copy), hel-1 (copy), nbg-3 (copy). Restore needs a single copy: keep the newest, delete each other one from the Volume's page in Ployz Cloud, which shows whether it is a mirror or an old copy, then run ployz volume restore data --from <server you kept>"
        );
        let several = no_writer_message(
            "data",
            &[copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
            Operator::Cloud,
            None,
        );
        assert!(!several.contains("mirror rm"), "{several}");
        assert_eq!(
            no_writer_message("data", &[], Operator::Cloud, None),
            "Volume data was deployed, but no Server in this Cluster holds a copy of it. If a Server you removed still holds its data, add that Server back, then run ployz volume restore data --from <server>. If the data is gone, run ployz volume rm data --env <environment> to delete the Volume's record, then add it back with ployz volume add data --env <environment> --mount <service>:<path> and deploy"
        );
    }

    #[test]
    fn no_writer_message_without_cloud_offers_restore_and_starting_empty() {
        assert_eq!(
            no_writer_message(
                "data",
                &[copy("fsn-2", CopyRole::Slot)],
                Operator::Cli,
                None
            ),
            "Volume data has no writer; fsn-2 holds its only copy. Make it the writer: ployz volume restore data --from fsn-2. To start over with an empty Volume instead, run ployz volume rm data, which deletes its data, then add it back with ployz volume add data --mount <service>:<path> and deploy"
        );
        assert_eq!(
            no_writer_message("data", &[], Operator::Cli, None),
            "Volume data was deployed, but no Server in this Cluster holds a copy of it. If a Server you removed still holds its data, add that Server back, then run ployz volume restore data --from <server>. If the data is gone, run ployz volume rm data --env <environment> to delete the Volume's record, then add it back with ployz volume add data --env <environment> --mount <service>:<path> and deploy"
        );
        assert_eq!(
            no_writer_message(
                "data",
                &[copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
                Operator::Cli,
                None
            ),
            "Volume data has no writer; it is held as fsn-2 (copy), hel-1 (copy). Restore needs a single copy: keep the newest, remove each other Server from the Cluster with ployz server rm, then run ployz volume restore data --from <server you kept>. To start over with an empty Volume instead, run ployz volume rm data, which deletes its data, then add it back with ployz volume add data --mount <service>:<path> and deploy"
        );
        assert_eq!(
            no_writer_message(
                "data",
                &[copy("hel-1", CopyRole::Switching)],
                Operator::Cli,
                None
            ),
            "Volume data is mid-Move; it is held as hel-1 (switching); stopping it needs Ployz Cloud"
        );
        for copies in [
            vec![],
            vec![copy("fsn-2", CopyRole::Slot)],
            vec![copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
            vec![copy("hel-1", CopyRole::Switching)],
        ] {
            let message = no_writer_message("data", &copies, Operator::Cli, None);
            for cloud_only in ["volume release", "Volume's page"] {
                assert!(!message.contains(cloud_only), "{copies:?}: {message}");
            }
        }
        let writer_elsewhere = [copy("hel-1", CopyRole::Writer)];
        assert_eq!(
            no_writer_message("data", &writer_elsewhere, Operator::Cli, None),
            no_writer_message("data", &writer_elsewhere, Operator::Cloud, None)
        );
    }

    #[test]
    fn no_writer_message_sends_a_mid_move_volume_to_its_move_not_to_restore() {
        for copies in [
            vec![copy("hel-1", CopyRole::Switching)],
            vec![
                copy("fsn-2", CopyRole::Slot),
                copy("hel-1", CopyRole::Switching),
            ],
        ] {
            let message = no_writer_message("data", &copies, Operator::Cloud, None);
            assert!(
                message.starts_with("Volume data is mid-Move; it is held as "),
                "{message}"
            );
            assert!(message.contains("hel-1 (switching)"), "{message}");
            assert!(
                message.ends_with("; ployz volume release data stops it"),
                "{message}"
            );
            assert!(!message.contains("restore"), "{message}");
        }
    }

    #[test]
    fn no_writer_message_names_a_writer_elsewhere_without_a_restore_line() {
        assert_eq!(
            no_writer_message(
                "data",
                &[
                    copy("fsn-2", CopyRole::Slot),
                    copy("hel-1", CopyRole::Writer)
                ],
                Operator::Cloud,
                None
            ),
            "Volume data's writer is on hel-1, so this Server cannot mount it"
        );
    }

    #[test]
    fn no_writer_message_starts_with_what_the_machine_observed() {
        let cases = [
            vec![],
            vec![copy("fsn-2", CopyRole::Slot)],
            vec![copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
            vec![copy("hel-1", CopyRole::Switching)],
            vec![copy("hel-1", CopyRole::Writer)],
        ];
        for copies in cases {
            let observed = no_writer_observation("data", &copies);
            for operator in [Operator::Cloud, Operator::Cli] {
                assert!(
                    no_writer_message("data", &copies, operator, None).starts_with(&observed),
                    "{observed}"
                );
            }
        }
    }
}
