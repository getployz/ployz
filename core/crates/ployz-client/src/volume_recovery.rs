//! The way back a Deploy refusal names for a Volume with no writer. The Machine that refused
//! reports only what it saw (`ployz_core::no_writer_observation`); this crate owns the
//! commands, so it adds them.

use ployz_core::{
    KnownCopy, MachineName, NoWriterCase, Operator, ServiceName, no_writer_observation,
};

/// A staged move whose new Volume a failed hand-over left copies of, while the Volume it
/// moves from has its writer again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Restage {
    pub service: ServiceName,
    /// The Volume the move takes its data from, as its owner named it.
    pub from: String,
    pub to: MachineName,
}

#[must_use]
pub fn no_writer_message(
    name: &str,
    copies: &[KnownCopy],
    operator: Operator,
    trashed_on: Option<&MachineName>,
    restage: Option<&Restage>,
) -> String {
    // Releasing such a copy would make stale data writable, and the move can't land on
    // it again, so the way back keeps it and stages a move into a new Volume. The move
    // staged two changes, the Service's and the new Volume's creation, and a Service's
    // discard takes every other change staged to it, so the diff comes first.
    if let Some(Restage { service, from, to }) = restage {
        let held = copies
            .iter()
            .map(|copy| copy.machine.as_str())
            .collect::<Vec<_>>()
            .join(" and ");
        return format!(
            "Volume {name} already has a copy on {held} from a move that didn't finish, and {from} has its writer again, so {service} won't move into {name}. Ployz keeps that copy and {from}'s data. Check ployz diff first: ployz discard {service} drops every change staged to {service}, so note any besides the move and stage it again afterwards; changes to anything else stay staged. Drop the move with ployz discard {service}, then ployz discard volumes.{name}, its new Volume; never discard volumes.{from}. Then mirror {from} again with ployz volume mirror {from} --to {to} --wait, stage the move with ployz service move {service} --to {to} and deploy. It moves into a new Volume beside the copy Ployz kept"
        );
    }
    let observed = no_writer_observation(name, copies);
    match (NoWriterCase::of(copies), operator, trashed_on) {
        // The copies here may predate the Trash entry, so none is named to promote.
        (
            NoWriterCase::OneCopy(_) | NoWriterCase::SeveralCopies,
            Operator::Cloud,
            Some(trashed),
        ) => format!(
            "{observed}. Its newest data may wait in {trashed}'s Trash, which keeps it for 7 days after the delete; ployz volume trash ls --server {trashed} shows it and when it expires. Keep every copy and restore that entry as a new Volume with ployz volume trash restore <id> --server {trashed} --into <new name>"
        ),
        (NoWriterCase::OneCopy(_) | NoWriterCase::SeveralCopies, Operator::Cli, Some(trashed)) => {
            format!(
                "{observed}. Its newest data may wait in {trashed}'s Trash, which keeps it for 7 days after the delete; sudo ployz volume trash ls on {trashed} shows it and when it expires. Restoring it as a new Volume needs Ployz Cloud, so keep every copy and {RESTORE_BACKUP}"
            )
        }
        (NoWriterCase::WriterElsewhere(_), _, _) => observed,
        (NoWriterCase::MidMove, Operator::Cloud, _) => {
            format!("{observed}; ployz volume release {name} stops it")
        }
        (NoWriterCase::MidMove, Operator::Cli, _) => {
            format!("{observed}; stopping it needs Ployz Cloud")
        }
        (NoWriterCase::NoCopy, _, _) => format!(
            "{observed}. If a Server you removed still holds its data, add that Server back, then run ployz volume restore {name} --from <server>. Otherwise {RESTORE_BACKUP}. If no backup holds it either, run ployz volume rm {name} --env <environment> to delete the Volume's record, then add it back with ployz volume add {name} --env <environment> --mount <service>:<path> and deploy"
        ),
        // The Server holding the copy decides whether it may write: only when it wrote the
        // Volume itself or its writer handed the Volume over. This crate can't tell which.
        (NoWriterCase::OneCopy(only), _, None) => format!(
            "{observed}. Make it the writer: ployz volume restore {name} --from {0}. {0} accepts that only if it wrote {name} itself or its writer handed it over; if it refuses, keep its copy and {1}",
            only.machine,
            way_back(name)
        ),
        // Copies carry no age or slot role, so no copy is named to keep or to delete.
        (NoWriterCase::SeveralCopies, _, None) => format!(
            "{observed}. Restore needs a single copy, so keep every one and {}",
            way_back(name)
        ),
    }
}

/// The way back when no copy here can show it may write, which deletes no data. `ployz volume
/// restore` names it too when it refuses beside another copy.
#[must_use]
pub fn way_back(name: &str) -> String {
    format!("reconnect the Server that wrote {name}, or {RESTORE_BACKUP}")
}

const RESTORE_BACKUP: &str = "restore a backup as a new Volume with ployz volume restore --backup <digest> --into <new name>";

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

    fn no_writer_message(
        name: &str,
        copies: &[KnownCopy],
        operator: Operator,
        trashed_on: Option<&MachineName>,
    ) -> String {
        super::no_writer_message(name, copies, operator, trashed_on, None)
    }

    const RESTORE_A_BACKUP: &str = "ployz volume restore --backup <digest> --into <new name>";

    #[test]
    fn no_writer_message_tries_the_only_copy_and_falls_back_to_a_backup() {
        for operator in [Operator::Cloud, Operator::Cli] {
            let one = no_writer_message("data", &[copy("fsn-2", CopyRole::Slot)], operator, None);
            assert!(
                one.contains("ployz volume restore data --from fsn-2"),
                "{one}"
            );
            assert!(one.contains(RESTORE_A_BACKUP), "{one}");

            let none = no_writer_message("data", &[], operator, None);
            assert!(
                none.contains("ployz volume restore data --from <server>"),
                "{none}"
            );
            assert!(none.contains(RESTORE_A_BACKUP), "{none}");
        }
    }

    #[test]
    fn no_writer_message_promotes_none_of_several_copies() {
        let copies = [copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)];
        for operator in [Operator::Cloud, Operator::Cli] {
            let message = no_writer_message("data", &copies, operator, None);
            assert!(!message.contains("--from"), "{message}");
            assert!(message.contains(RESTORE_A_BACKUP), "{message}");
        }
    }

    #[test]
    fn no_writer_message_restores_trashed_data_as_a_new_volume_through_cloud_only() {
        let first = name("fsn-1");
        for copies in [
            vec![copy("fsn-2", CopyRole::Slot)],
            vec![copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
        ] {
            let cloud = no_writer_message("data", &copies, Operator::Cloud, Some(&first));
            assert!(
                cloud.contains("ployz volume trash restore <id> --server fsn-1 --into <new name>"),
                "{cloud}"
            );
            let cli = no_writer_message("data", &copies, Operator::Cli, Some(&first));
            assert!(!cli.contains("--server"), "{cli}");
            assert!(cli.contains(RESTORE_A_BACKUP), "{cli}");
            for message in [&cloud, &cli] {
                assert!(!message.contains("--from"), "{message}");
                assert!(message.contains("trash ls"), "{message}");
            }
        }
    }

    #[test]
    fn no_writer_message_never_deletes_a_copy_that_still_exists() {
        let first = name("fsn-1");
        for copies in [
            vec![copy("fsn-2", CopyRole::Slot)],
            vec![copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
            vec![copy("hel-1", CopyRole::Switching)],
            vec![copy("hel-1", CopyRole::Writer)],
        ] {
            for operator in [Operator::Cloud, Operator::Cli] {
                for trashed_on in [None, Some(&first)] {
                    let message = no_writer_message("data", &copies, operator, trashed_on);
                    for deletes in [
                        "volume rm",
                        "server rm",
                        "mirror rm",
                        "leftovers rm",
                        "trash empty",
                        "delete each",
                    ] {
                        assert!(!message.contains(deletes), "{copies:?}: {message}");
                    }
                }
            }
        }
    }

    #[test]
    fn no_writer_message_stops_a_move_only_through_cloud() {
        assert_eq!(
            no_writer_message(
                "data",
                &[copy("hel-1", CopyRole::Switching)],
                Operator::Cli,
                None
            ),
            "Volume data is mid-Move; it is held as hel-1 (switching); stopping it needs Ployz Cloud"
        );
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
