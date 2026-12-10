use std::time::Duration;

use crate::{
    connect::{ConnectError, SystemConnector},
    context::SshDestination,
};

#[test]
fn missing_ssh_client_formats_cleanly_as_failure() {
    let failure = crate::failure::Failure::from(ConnectError::SshClientMissing);
    assert_eq!(
        failure.to_string(),
        "local ssh client not found; install an ssh client"
    );
    assert!(!failure.to_string().contains("os error"), "{failure}");
}

#[test]
fn ssh_timeout_flag_is_global_and_reaches_transport_arguments() {
    for (args, seconds) in [
        (vec!["ployz", "ps"], 20),
        (vec!["ployz", "--ssh-timeout", "17", "ps"], 17),
        (vec!["ployz", "ps", "--ssh-timeout", "17"], 17),
        (vec!["ployz", "server", "ls", "--ssh-timeout", "17"], 17),
    ] {
        let root = crate::cli::command().try_get_matches_from(args).unwrap();
        let mut matches = &root;
        loop {
            let timeout = crate::cli::ssh_timeout(matches);
            assert_eq!(timeout, Duration::from_secs(seconds));
            let connector = SystemConnector::default().with_ssh_timeout(timeout);
            let args = connector.ssh_args_for_test(&SshDestination::parse("user@host").unwrap());
            assert!(args.contains(&format!("ConnectTimeout={seconds}")));
            let Some((_, child)) = matches.subcommand() else {
                break;
            };
            matches = child;
        }
    }
    for value in ["0", "-1", "abc", "1.5", "4294967296"] {
        assert!(
            crate::cli::command()
                .try_get_matches_from(["ployz", "ls", "--ssh-timeout", value])
                .is_err()
        );
    }
}
