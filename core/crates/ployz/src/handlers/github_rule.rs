//! `ployz github rule`: ending the standing approval of every push to one branch, and what
//! `ployz deploy` shows and reads when it signs that approval with this CLI's Device key.
//! Cloud only keeps and relays the signed rule: each Server checks the signature, the
//! builder's GitHub tokens, the branch head and the settings before it runs anything.

use clap::Command;

use super::place;

pub(super) fn group(command: Command) -> Command {
    command
        .about("Deploy every push of a branch on servers that enforce device approval")
        .after_help(
            "A deploy that builds from GitHub approves it. Revoke it with ployz github rule end.",
        )
}

/// The verb an older script still calls, kept hidden: it says where turning the rule on went.
pub(super) fn approve_command(command: Command) -> Command {
    command.hide(true).arg(
        clap::Arg::new("args")
            .num_args(0..)
            .trailing_var_arg(true)
            .allow_hyphen_values(true),
    )
}

pub(super) fn ls_command(command: Command) -> Command {
    place::scoped(command)
        .about("List the Environment's automatic deploy rules")
        .long_about(
            "List each automatic deploy rule: the branch or image repository it deploys from, \
             its services, and whether it is on, waits for your next deploy after a service it \
             covers changed, or revoked.",
        )
}

pub(super) fn end_command(command: Command) -> Command {
    place::scoped(command)
        .about("Revoke automatic deploys")
        .long_about(
            "Sign the last generation of an automatic deploy rule with this device's key: a \
             branch's, or an image repository's. Your servers refuse every build and deploy \
             under the rule from then on.",
        )
        .arg(
            clap::Arg::new("branch")
                .long("branch")
                .value_name("BRANCH")
                .conflicts_with("image")
                .help(
                    "The branch whose pushes stop deploying, when several have a rule, as main \
                     or acme/web:main",
                ),
        )
        .arg(
            clap::Arg::new("image")
                .long("image")
                .value_name("REPOSITORY")
                .help(
                    "The image repository whose pushed images stop deploying, as \
                     ghcr.io/acme/web",
                ),
        )
}
