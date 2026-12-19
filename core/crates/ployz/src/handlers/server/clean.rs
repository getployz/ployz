use clap::Command;

use crate::cli::{base, value};

pub(crate) fn command(command: Command) -> Command {
    base(command, "Remove a Namespace on your Servers that isn't in any Project; lists them without --namespace",
    )
    .long_about(
        "Remove a Namespace the Servers run that no Environment owns, such as one a failed \
         teardown left behind: its containers, and its Volumes with their data. Without \
         --namespace, lists those Namespaces. It lists the Volumes whose data goes and asks \
         yes or no; --yes answers it, and without a terminal or --yes it fails with exit 4.",
    )
    .arg(
        value("namespace", None)
            .value_name("NAMESPACE")
            .help("The Namespace to remove; without it, lists them"),
    )
    .arg(crate::cli::yes("Remove it without asking").requires("namespace"))
}
