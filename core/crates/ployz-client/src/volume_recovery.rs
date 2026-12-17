//! The way back a Deploy refusal names for a Volume with no writer. The Machine that refused
//! reports only what it saw (`ployz_core::no_writer_observation`); this crate owns the
//! commands, so it adds them.

use ployz_core::{KnownCopy, MachineName, NoWriterCase, Operator, no_writer_observation};

#[must_use]
pub fn no_writer_message(
    name: &str,
    copies: &[KnownCopy],
    operator: Operator,
    trashed_on: Option<&MachineName>,
) -> String {
    let observed = no_writer_observation(name, copies);
    match (NoWriterCase::of(copies), operator, trashed_on) {
        (NoWriterCase::OneCopy(_) | NoWriterCase::SeveralCopies, _, Some(trashed)) => format!(
            "{observed}. Its newest data may wait in {trashed}'s Trash, which keeps it for 7 days after the delete; ployz volume trash ls --server {trashed} shows it and when it expires. Nothing is lost, but bringing it back into this Environment isn't supported yet"
        ),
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

/// The way back when no copy here can show it may write, which deletes no data.
fn way_back(name: &str) -> String {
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

    #[test]
    fn no_writer_message_offers_restore_as_a_try_and_keeps_every_copy() {
        for operator in [Operator::Cloud, Operator::Cli] {
            assert_eq!(
                no_writer_message("data", &[copy("fsn-2", CopyRole::Slot)], operator, None),
                "Volume data has no writer; fsn-2 holds its only copy. Make it the writer: ployz volume restore data --from fsn-2. fsn-2 accepts that only if it wrote data itself or its writer handed it over; if it refuses, keep its copy and reconnect the Server that wrote data, or restore a backup as a new Volume with ployz volume restore --backup <digest> --into <new name>"
            );
            assert_eq!(
                no_writer_message(
                    "data",
                    &[copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
                    operator,
                    None
                ),
                "Volume data has no writer; it is held as fsn-2 (copy), hel-1 (copy). Restore needs a single copy, so keep every one and reconnect the Server that wrote data, or restore a backup as a new Volume with ployz volume restore --backup <digest> --into <new name>"
            );
            assert_eq!(
                no_writer_message("data", &[], operator, None),
                "Volume data was deployed, but no Server in this Cluster holds a copy of it. If a Server you removed still holds its data, add that Server back, then run ployz volume restore data --from <server>. Otherwise restore a backup as a new Volume with ployz volume restore --backup <digest> --into <new name>. If no backup holds it either, run ployz volume rm data --env <environment> to delete the Volume's record, then add it back with ployz volume add data --env <environment> --mount <service>:<path> and deploy"
            );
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
                    for deletes in ["volume rm", "server rm", "mirror rm", "delete each"] {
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
