use crate::cloud;
use crate::cluster::{Call, Wait};
use std::fs::OpenOptions;
use std::io::{Read, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use clap::{ArgMatches, Command};
use ployz_core::{
    CopyFrom, DescribeContractRequest, Hint, KEEP_KEY_COPY_CAPABILITY, KeepKeyCopyRequest,
    KeyCopyKept, MachineLayout, RECOVER_SEALING_KEY_CAPABILITY, RecoverSealingKeyRequest,
    RecoveryCode, RecoveryRefusal, RpcErrorCode, SealingKeyBackup, SealingPublicKey,
    WRAP_SEALING_KEY_CAPABILITY, op, sealing_backup::BACKUP_LEN,
};
use serde::Deserialize;
use serde_json::json;

use super::{Error, config_path, leaf_matches, route, runtime};
use crate::cli::{Rerun, base, positional, switch, value};
use crate::cloud::account::Credential;
use crate::cloud::login::LoginError;
use crate::connect::{Client, ConnectError};
use crate::context::{ContextError, Transport};
use crate::enrollment::recovery::{
    KEEP_THE_CODE, RECOVERY_CODE_NOT_SAVED, shows_code, wrap_sealing_key,
};
use crate::ui::{self, Fields};

const CODE_LIMIT: usize = 256;
const NOT_AVAILABLE: &str = "Sealing Key recovery isn't available for this organization.";
const ROTATE_AGAIN: &str =
    "The old recovery code may no longer work. Run ployz recovery rotate now.";
const RECOVERY_ROW: &str = "sealing/recovery";
const ROTATE_ROW: &str = "sealing/rotate";
const NO_ONE_SEES_THE_CODE: &str = "No terminal to show the new recovery code; nothing was \
     rotated. Run it in a terminal, or pass --json --show-recovery-code.";
const NO_ONE_SEES_THE_EXPORT: &str = "No terminal to show the file's recovery code; nothing was \
     exported. Run it in a terminal, or pass --json --show-recovery-code.";
const KEEP_THE_FILE: &str =
    "Keep the file and its recovery code apart; ployz recover --file needs both.";
const EXPORT_NOT_SAVED: &str =
    "Recovery code not shown, so the file was removed. Run ployz recovery export again.";

pub(super) fn group(command: Command) -> Command {
    base(command, "Back up the Sealing Key with a recovery code")
}

pub(super) fn recover_command(command: Command) -> Command {
    base(command, "Open the Sealing Key with a recovery code")
        .long_about(
            "Opens this computer's recovery copy when it holds one for the key the Server \
             awaits. Otherwise asks for the recovery code without echoing it, or reads it \
             from stdin with --code-stdin, and hands it to the Server's daemon. Runs on the \
             Server or over --connect; never through Cloud.",
        )
        .arg(switch("code-stdin", None).help(
            "Read the recovery code from stdin; with --bucket, the access key ID, the secret \
             access key and the code, one per line",
        ))
        .arg(
            value("bucket", None).value_name("URL").help(
                "Read the Sealing Key's copy from this bucket, as https://<endpoint>/<bucket>",
            ),
        )
        .arg(
            value("bucket-region", None)
                .default_value("auto")
                .requires("bucket")
                .help("The bucket's region"),
        )
        .arg(
            value("file", None)
                .value_name("PATH")
                .conflicts_with("bucket")
                .help("Open the Sealing Key's copy that ployz recovery export wrote to this file"),
        )
}

pub(super) fn export_command(command: Command) -> Command {
    base(
        command,
        "Save the Sealing Key to a file under a new recovery code",
    )
    .long_about(
        "Wraps the Sealing Key under a fresh code, writes that backup to PATH readable only \
             by you, then prints the code once. Refuses a PATH that exists. Other backups keep \
             their codes. Runs on the Server or over --connect; never through Cloud.",
    )
    .arg(positional("path", true).help("Where to write the backup"))
    .arg(switch("show-recovery-code", None).help("Print the recovery code under --json"))
}

pub(super) fn rotate_command(command: Command) -> Command {
    base(command, "Make a new recovery code")
        .long_about(
            "Wraps the Sealing Key under a fresh code, stores that backup in Cloud, or signed \
         out in the Cluster's backup bucket, then prints the code once. The old code stops \
         working there. Runs on the Server or over --connect; never through Cloud.",
        )
        .arg(switch("show-recovery-code", None).help("Print the recovery code under --json"))
}

pub(super) fn recover(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    // Unlocked: the hidden prompt reads stdin itself, and would wait forever on a held lock.
    recover_from(root, std::io::stdin(), out)
}

fn recover_from(root: &ArgMatches, stdin: impl Read, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let file = matches
        .get_one::<String>("file")
        .map(|path| read_backup(Path::new(path)))
        .transpose()?;
    let runtime = runtime()?;
    let mut client = runtime.block_on(dial(matches, "ployz recover"))?;
    runtime.block_on(require(
        &mut client,
        RECOVER_SEALING_KEY_CAPABILITY,
        "ployz recover",
    ))?;
    if let Some(backup) = file {
        let code = read_code(matches, stdin)?;
        let recovered = runtime
            .block_on(recover_with(&mut client, &code, Some(backup)))
            .map_err(|refused| match refusal(&refused) {
                Some(RecoveryRefusal::Malformed) => not_a_backup(),
                _ => recover_failure(refused, &Rerun::again(root)),
            })?;
        return out
            .fields(
                &json!({ "publicKey": recovered }),
                &Fields::new().field("Sealing key", recovered),
            )
            .map_err(Into::into);
    }
    if let Some(url) = matches.get_one::<String>("bucket") {
        return recover_from_bucket(root, url, stdin, &runtime, &mut client, out);
    }
    if !matches.get_flag("code-stdin") {
        match runtime.block_on(crate::recovery_copy::recover(
            &mut client,
            &config_path(matches)?,
        )) {
            Ok(Some(recovered)) => {
                return out
                    .fields(
                        &json!({ "publicKey": recovered }),
                        &Fields::new().field("Sealing key", recovered),
                    )
                    .map_err(Into::into);
            }
            Ok(None) => {}
            Err(crate::recovery_copy::CopyError::Server(refused))
                if crate::coded::Coded::code(&refused).as_str() == ployz_core::FORBIDDEN_CODE =>
            {
                ui::warn(format!(
                    "The Server refused the recovery copy. If it doesn't trust this computer yet, as after adding it back with an install code, run {}, then {}. Or enter the recovery code now.",
                    Rerun::then(root, &["device", "approve", "--this-device"]).line(),
                    Rerun::again(root).line(),
                ));
            }
            Err(error) => ui::warn(format!("{error}. Enter the recovery code instead.")),
        }
    }
    let code = read_code(matches, stdin)?;
    let again = Rerun::again(root);
    let recovered = match runtime.block_on(recover_with(&mut client, &code, None)) {
        Ok(recovered) => recovered,
        Err(refused) => {
            let why = refusal(&refused);
            if !matches!(
                why,
                Some(RecoveryRefusal::NoBackup | RecoveryRefusal::WrongCode)
            ) {
                return Err(recover_failure(refused, &again));
            }
            // A rotation may have left Cloud a backup under a newer code than the seed's.
            let credential = match route::signed_in(&runtime, matches) {
                Ok(credential) => credential,
                Err(error) if why == Some(RecoveryRefusal::NoBackup) => return Err(error),
                Err(_) => None,
            };
            let Some(credential) = credential else {
                if why == Some(RecoveryRefusal::NoBackup) {
                    return Err(sign_in_for_backup());
                }
                return Err(recover_failure(refused, &again));
            };
            runtime.block_on(recover_from_cloud(
                &mut client,
                &credential,
                &code,
                refused,
                &again,
            ))?
        }
    };
    out.fields(
        &json!({ "publicKey": recovered }),
        &Fields::new().field("Sealing key", recovered),
    )
    .map_err(Into::into)
}

fn recover_from_bucket(
    root: &ArgMatches,
    url: &str,
    stdin: impl Read,
    runtime: &tokio::runtime::Runtime,
    client: &mut Client,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let region = matches
        .get_one::<String>("bucket-region")
        .map_or("auto", String::as_str);
    let (credentials, code) = if matches.get_flag("code-stdin") {
        let [access_key_id, secret_access_key, code] =
            super::backup::stdin_lines(stdin, "--code-stdin")?;
        (
            ployz_core::backup::BucketCredentials {
                access_key_id,
                secret_access_key,
            },
            parse_code(&code)?,
        )
    } else {
        let credentials = super::backup::prompted_credentials("--code-stdin")?;
        (credentials, read_code(matches, stdin)?)
    };
    let bucket = super::backup::bucket_at(url, region, credentials)?;
    let recovered = runtime
        .block_on(client.call::<op::RecoverSealingKey>(
            RecoverSealingKeyRequest {
                code,
                from: CopyFrom::Bucket { bucket },
            },
            Call::converging().waiting(Wait::standard()),
        ))
        .map_err(|refused| match refusal(&refused) {
            Some(RecoveryRefusal::NoBackup) => Error::conflict(
                "That bucket holds no copy of a Sealing Key; nothing was recovered.",
            ),
            _ => recover_failure(refused, &Rerun::again(root)),
        })?;
    out.fields(
        &json!({ "publicKey": recovered.public_key }),
        &Fields::new().field("Sealing key", recovered.public_key),
    )
    .map_err(Into::into)
}

/// Try Cloud's backup of the Sealing Key.
async fn recover_from_cloud(
    client: &mut Client,
    credential: &Credential,
    code: &RecoveryCode,
    refused: ConnectError,
    again: &Rerun,
) -> Result<SealingPublicKey, Error> {
    let organization = cloud::account::acting_in(credential).await?;
    let backup = recovery_row(credential, &organization.id)
        .await?
        .and_then(|row| row.backup);
    let Some(backup) = backup else {
        if refusal(&refused) == Some(RecoveryRefusal::NoBackup) {
            return Err(Error::conflict(
                "Nothing to recover from: neither this Server nor Cloud holds a backup.",
            ));
        }
        return Err(recover_failure(refused, again));
    };
    recover_with(client, code, Some(backup))
        .await
        .map_err(|refused| recover_failure(refused, again))
}

fn sign_in_for_backup() -> Error {
    Error::coded(
        RpcErrorCode::Unauthenticated,
        "This Server holds no backup of the Sealing Key. Sign in so ployz recover can use Cloud's.",
    )
    .hint(Hint::Next("ployz login".to_owned()))
}

pub(super) fn rotate(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    rotate_for(root, ui::stdout_is_terminal(), out)
}

fn rotate_for(
    root: &ArgMatches,
    stdout_is_terminal: bool,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    // Rotating retires the old code, so never mint a new one no one will see.
    if !shows_code(
        matches.get_flag("show-recovery-code"),
        ui::json(),
        stdout_is_terminal,
    ) {
        return Err(Error::usage(NO_ONE_SEES_THE_CODE));
    }
    let runtime = runtime()?;
    let credential = route::signed_in(&runtime, matches)?;
    let mut client = runtime.block_on(dial(matches, "ployz recovery rotate"))?;
    runtime.block_on(require(
        &mut client,
        WRAP_SEALING_KEY_CAPABILITY,
        "ployz recovery rotate",
    ))?;
    let Some(credential) = credential else {
        let (public_key, code) = runtime.block_on(rotate_in_bucket(&mut client))?;
        return print_code(
            public_key,
            &code,
            KEEP_THE_CODE,
            RECOVERY_CODE_NOT_SAVED,
            out,
        );
    };
    let (public_key, code) = runtime.block_on(async {
        let organization = cloud::account::acting_in(&credential).await?;
        let row = recovery_row(&credential, &organization.id)
            .await?
            .ok_or_else(|| Error::unavailable(NOT_AVAILABLE))?;
        let code = RecoveryCode::generate();
        let wrapped = wrap_sealing_key(&mut client, &code).await?;
        if wrapped.public_key != row.public_key {
            return Err(Error::conflict(
                "This Server holds a Sealing Key other than the one Cloud backs up; nothing was rotated.",
            ));
        }
        let rotated: Rotated = cloud::account::call(
            &credential,
            reqwest::Method::POST,
            ROTATE_ROW,
            Some(&json!({
                "organizationId": organization.id,
                "publicKey": wrapped.public_key,
                "currentDigest": row.digest,
                "backup": wrapped.backup,
            })),
        )
        .await
        .map_err(rotate_failure)?;
        if rotated.digest != wrapped.digest() {
            return Err(Error::unavailable(format!(
                "Cloud stored a backup other than the one this Server wrapped. {ROTATE_AGAIN}"
            )));
        }
        let kept = client
            .call::<op::KeepKeyCopy>(
                KeepKeyCopyRequest {
                    backup: wrapped.backup.clone(),
                    generation: rotated.generation.max(super::backup::now_secs()),
                },
                Call::converging().waiting(Wait::standard()),
            )
            .await;
        if let Err(error) = kept {
            ui::warn(format!(
                "Keep your old recovery code too: the backup bucket still holds the Sealing Key under it ({error}). To move the bucket to a new code, run {} again.",
                Rerun::again(root).line()
            ));
        }
        Ok((wrapped.public_key, code))
    })?;
    print_code(
        public_key,
        &code,
        KEEP_THE_CODE,
        RECOVERY_CODE_NOT_SAVED,
        out,
    )
}

async fn rotate_in_bucket(client: &mut Client) -> Result<(SealingPublicKey, RecoveryCode), Error> {
    require(client, KEEP_KEY_COPY_CAPABILITY, "ployz recovery rotate").await?;
    let code = RecoveryCode::generate();
    let wrapped = wrap_sealing_key(client, &code).await?;
    let kept = client
        .call::<op::KeepKeyCopy>(
            KeepKeyCopyRequest {
                backup: wrapped.backup,
                generation: super::backup::now_secs(),
            },
            Call::converging().waiting(Wait::standard()),
        )
        .await?;
    match kept {
        KeyCopyKept::Written => Ok((wrapped.public_key, code)),
        KeyCopyKept::NoBucket => Err(Error::conflict(
            "Signed out, ployz recovery rotate moves the backup bucket's copy, and this \
             Cluster has no bucket; nothing was rotated. Sign in, or save a copy with \
             ployz recovery export PATH.",
        )),
    }
}

pub(super) fn export(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    export_for(root, ui::stdout_is_terminal(), out)
}

fn export_for(
    root: &ArgMatches,
    stdout_is_terminal: bool,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let path = Path::new(matches.get_one::<String>("path").map_or("", String::as_str));
    if !shows_code(
        matches.get_flag("show-recovery-code"),
        ui::json(),
        stdout_is_terminal,
    ) {
        return Err(Error::usage(NO_ONE_SEES_THE_EXPORT));
    }
    if path.symlink_metadata().is_ok() {
        return Err(exists(path));
    }
    let runtime = runtime()?;
    let mut client = runtime.block_on(dial(matches, "ployz recovery export"))?;
    runtime.block_on(require(
        &mut client,
        WRAP_SEALING_KEY_CAPABILITY,
        "ployz recovery export",
    ))?;
    let code = RecoveryCode::generate();
    let wrapped = runtime.block_on(wrap_sealing_key(&mut client, &code))?;
    write_backup(path, &wrapped.backup)?;
    print_code(
        wrapped.public_key,
        &code,
        KEEP_THE_FILE,
        EXPORT_NOT_SAVED,
        out,
    )
    .inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

fn write_backup(path: &Path, backup: &SealingKeyBackup) -> Result<(), Error> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => exists(path),
            _ => Error::caused(
                RpcErrorCode::InvalidArgument,
                format!("Could not create {}; nothing was exported", path.display()),
                error,
            ),
        })?;
    file.write_all(backup.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|error| {
            let _ = std::fs::remove_file(path);
            Error::caused(
                RpcErrorCode::Unavailable,
                format!("Could not write {}; nothing was exported", path.display()),
                error,
            )
        })
}

fn exists(path: &Path) -> Error {
    Error::conflict(format!(
        "{} already exists; nothing was exported. Pick a new path.",
        path.display()
    ))
}

fn read_backup(path: &Path) -> Result<SealingKeyBackup, Error> {
    let file = std::fs::File::open(path).map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("Could not open {}", path.display()),
            error,
        )
    })?;
    let bytes = super::read_bounded(file, BACKUP_LEN).map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("Could not read {}", path.display()),
            error,
        )
    })?;
    match bytes {
        Some(bytes) if bytes.len() == BACKUP_LEN => Ok(SealingKeyBackup::from_bytes(bytes)),
        _ => Err(not_a_backup()),
    }
}

fn not_a_backup() -> Error {
    Error::coded(
        RpcErrorCode::InvalidArgument,
        "That file isn't a Sealing Key backup from ployz recovery export; nothing was recovered.",
    )
}

pub(crate) fn print_code(
    public_key: SealingPublicKey,
    code: &RecoveryCode,
    keep: &str,
    not_saved: &'static str,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let code = code.reveal();
    if !ui::json() {
        ui::write_fields(&Fields::new().field("Recovery code", code.as_str()))
            .map_err(|error| Error::caused(RpcErrorCode::Unavailable, not_saved, error))?;
        ui::note(keep);
    }
    out.json_only(&json!({ "publicKey": public_key, "recoveryCode": code.as_str() }))
        .map_err(|error| Error::from(error).context(not_saved))
}

pub(super) async fn dial(matches: &ArgMatches, verb: &str) -> Result<Client, Error> {
    let selected = crate::connect::resolve_connections(
        &config_path(matches)?,
        crate::cli::connection(matches),
        matches
            .try_get_one::<String>("context")
            .ok()
            .flatten()
            .map(String::as_str),
        &MachineLayout::production().socket(),
    )
    .map_err(|error| {
        if matches!(error, ConnectError::Context(ContextError::NoConfig)) {
            cloud_routed(verb)
        } else {
            error.into()
        }
    })?;
    if selected
        .connections
        .iter()
        .any(|connection| matches!(connection.transport(), Transport::Management(_)))
    {
        return Err(cloud_routed(verb));
    }
    let connector = crate::cli::connector(matches);
    Ok(crate::connect::connect_selected_in_order(selected, connector).await?)
}

/// Refuses a Server whose daemon predates `capability`, naming the Server.
pub(super) async fn require(
    client: &mut Client,
    capability: &str,
    verb: &str,
) -> Result<(), Error> {
    let contract = client
        .call::<op::DescribeContract>(
            DescribeContractRequest {},
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    if contract.supports(capability) {
        return Ok(());
    }
    Err(Error::detailed(
        RpcErrorCode::Unsupported,
        format!(
            "Server {} needs a newer daemon for {verb}. Update ployzd there, then run it again.",
            contract.machine_id
        ),
        json!({ "capability": capability, "target": contract.machine_id }),
    ))
}

fn cloud_routed(verb: &str) -> Error {
    Error::usage(format!(
        "{verb} doesn't run through Cloud. Run it on the Server, or pass --connect ssh://user@host."
    ))
}

fn read_code(matches: &ArgMatches, stdin: impl Read) -> Result<RecoveryCode, Error> {
    let raw = if matches.get_flag("code-stdin") {
        let bytes = super::read_bounded(stdin, CODE_LIMIT)
            .map_err(|error| {
                Error::caused(
                    RpcErrorCode::InvalidArgument,
                    "Could not read the recovery code from stdin",
                    error,
                )
            })?
            .ok_or_else(|| {
                Error::usage(format!(
                    "stdin holds more than {}; a recovery code is 26 letters and digits",
                    ployz_core::Bytes(CODE_LIMIT as u64).exact()
                ))
            })?;
        String::from_utf8(bytes)
            .map_err(|_| Error::usage("The recovery code on stdin isn't UTF-8"))?
    } else {
        ui::secret(
            "Recovery code",
            |why| {
                Error::coded(
                    RpcErrorCode::Unauthenticated,
                    format!(
                        "Ployz can't ask for the recovery code, as {why}. Pipe it with --code-stdin."
                    ),
                )
            },
            "Cancelled. Nothing was recovered.",
        )?
    };
    parse_code(&raw)
}

fn parse_code(raw: &str) -> Result<RecoveryCode, Error> {
    RecoveryCode::parse(raw).map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            "That isn't a recovery code.",
            error,
        )
    })
}

async fn recover_with(
    client: &mut Client,
    code: &RecoveryCode,
    backup: Option<SealingKeyBackup>,
) -> Result<SealingPublicKey, ConnectError> {
    let from = match backup {
        Some(backup) => CopyFrom::Sent { backup },
        None => CopyFrom::Seed,
    };
    let recovered = client
        .call::<op::RecoverSealingKey>(
            RecoverSealingKeyRequest {
                code: code.clone(),
                from,
            },
            Call::converging().waiting(Wait::standard()),
        )
        .await?;
    Ok(recovered.public_key)
}

/// The daemon answers a refusal as its own error, so it arrives as [`ConnectError::Remote`].
fn refusal(error: &ConnectError) -> Option<RecoveryRefusal> {
    let ConnectError::Remote(answered) = error else {
        return None;
    };
    answered.evidence::<RecoveryRefusal>()
}

/// The refusal, naming `again`, this command line, where a corrected code may answer it.
fn recover_failure(error: ConnectError, again: &Rerun) -> Error {
    let Some(refusal) = refusal(&error) else {
        return error.into();
    };
    match refusal {
        RecoveryRefusal::WrongCode => Error::coded(
            RpcErrorCode::InvalidArgument,
            "That recovery code is wrong.",
        )
        .hint(again.clone()),
        RecoveryRefusal::OtherKey => Error::coded(
            RpcErrorCode::InvalidArgument,
            "That recovery code opens another Sealing Key, not the one this Cluster awaits.",
        ),
        RecoveryRefusal::HeldAnother => Error::conflict(
            "This Cluster already holds another Sealing Key; nothing was recovered.",
        ),
        RecoveryRefusal::NothingAwaited | RecoveryRefusal::NotHeld => {
            Error::conflict("Nothing to recover: this Cluster isn't awaiting its Sealing Key.")
        }
        RecoveryRefusal::NoBackup => Error::conflict(
            "Nothing to recover from: this Server holds no backup of the Sealing Key.",
        ),
        RecoveryRefusal::CloudRouted => cloud_routed("ployz recover"),
        RecoveryRefusal::Malformed => Error::coded(
            RpcErrorCode::InvalidArgument,
            "The Server refused the recovery code as malformed.",
        ),
        RecoveryRefusal::Superseded | RecoveryRefusal::Unopenable => error.into(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecoveryRow {
    pub(super) public_key: SealingPublicKey,
    pub(super) backup: Option<SealingKeyBackup>,
    digest: Option<String>,
    pub(super) generation: u64,
}

#[derive(Deserialize)]
struct Rotated {
    digest: String,
    generation: u64,
}

pub(super) async fn recovery_row(
    credential: &Credential,
    organization_id: &str,
) -> Result<Option<RecoveryRow>, Error> {
    match cloud::account::call::<RecoveryRow>(
        credential,
        reqwest::Method::POST,
        RECOVERY_ROW,
        Some(&json!({ "organizationId": organization_id })),
    )
    .await
    {
        Ok(row) => Ok(Some(row)),
        Err(LoginError::Status { status: 404, .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn rotate_failure(error: LoginError) -> Error {
    if let LoginError::Status { status: 404, .. } = error {
        return Error::unavailable(NOT_AVAILABLE);
    }
    if let LoginError::Status { status: 409, .. } = error {
        return Error::conflict(format!(
            "Another rotation reached Cloud first. {ROTATE_AGAIN}"
        ));
    }
    // A 5xx may come after Cloud stored the backup, so it confirms nothing.
    if matches!(
        error,
        LoginError::Unreachable { .. }
            | LoginError::Unanswered { .. }
            | LoginError::Reply(_)
            | LoginError::Status {
                status: 500..=599,
                ..
            }
    ) {
        return Error::unavailable(format!(
            "Cloud didn't confirm the new backup. {ROTATE_AGAIN}"
        ));
    }
    error.into()
}

#[cfg(test)]
mod tests {
    use crate::cloud::enroll::RecoveryBackup;
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use ployz_core::{
        CapabilityName, ContractDescription, Evidence, MachineId, RpcRequestBody, RpcResponse,
        SealingKeyRecovered, SealingKeyWrapped,
    };
    use serde_json::Value;

    use super::*;
    use crate::cloud::account::testing::fake_cloud;
    use crate::connect::test_support::unix_daemon_describing;
    use crate::handlers::verbs;

    const CODE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const ROTATE: &[&str] = &["recovery", "rotate", "--show-recovery-code"];
    const CAPABILITY_LEN: usize = 86;

    fn key(byte: u8) -> SealingPublicKey {
        SealingPublicKey::from_bytes([byte; 32])
    }

    fn wrapped_backup() -> SealingKeyBackup {
        SealingKeyBackup::from_bytes([7; BACKUP_LEN].to_vec())
    }

    fn cloud_backup_bytes() -> SealingKeyBackup {
        SealingKeyBackup::from_bytes(b"kept by cloud".to_vec())
    }

    struct Cloud {
        url: String,
        requests: Arc<Mutex<Vec<(String, String)>>>,
    }

    fn cloud(reply: impl Fn(&str, &Value) -> (u16, Value) + Send + 'static) -> Cloud {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let url = fake_cloud(move |route, body| {
            seen.lock()
                .unwrap()
                .push((route.to_owned(), body.to_owned()));
            let body: Value = serde_json::from_str(body).unwrap();
            reply(route, &body)
        });
        Cloud { url, requests }
    }

    impl Cloud {
        fn routes(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .map(|(route, _)| route.clone())
                .collect()
        }

        fn body_of(&self, route: &str) -> Value {
            let requests = self.requests.lock().unwrap();
            let (_, body) = requests
                .iter()
                .find(|(seen, _)| seen == route)
                .unwrap_or_else(|| panic!("no request to {route}"));
            serde_json::from_str(body).unwrap()
        }

        fn never_saw(&self, secret: &str) {
            for (route, body) in self.requests.lock().unwrap().iter() {
                assert!(!body.contains(secret), "{route} carried the code: {body}");
            }
        }
    }

    fn recovery_row(public_key: SealingPublicKey, backup: Option<SealingKeyBackup>) -> Value {
        json!({ "publicKey": public_key, "backup": backup, "digest": "current-digest", "generation": 1 })
    }

    fn digest_of(rotate_body: &Value) -> String {
        let posted = RecoveryBackup {
            public_key: serde_json::from_value(rotate_body.get("publicKey").unwrap().clone())
                .unwrap(),
            backup: serde_json::from_value(rotate_body.get("backup").unwrap().clone()).unwrap(),
        };
        posted.digest()
    }

    struct Daemon {
        socket: PathBuf,
        machine_id: MachineId,
        requests: Arc<AtomicUsize>,
        recoveries: Arc<Mutex<Vec<Option<SealingKeyBackup>>>>,
        has_bucket: Arc<AtomicBool>,
        kept: Arc<Mutex<Vec<KeepKeyCopyRequest>>>,
        _runtime: tokio::runtime::Runtime,
    }

    fn daemon(dir: &Path, held: SealingPublicKey, seed: bool) -> Daemon {
        seeded_under(dir, held, seed.then_some(CODE))
    }

    /// A Server whose seed opens under `seed`, and any sent backup under [`CODE`].
    fn seeded_under(dir: &Path, held: SealingPublicKey, seed: Option<&'static str>) -> Daemon {
        advertising(
            dir,
            held,
            seed,
            &[
                WRAP_SEALING_KEY_CAPABILITY,
                RECOVER_SEALING_KEY_CAPABILITY,
                KEEP_KEY_COPY_CAPABILITY,
            ],
        )
    }

    /// [`seeded_under`] advertising only `capabilities`, and answering the rest
    /// `unimplemented` as a daemon that predates them does.
    fn advertising(
        dir: &Path,
        held: SealingPublicKey,
        seed: Option<&'static str>,
        capabilities: &'static [&'static str],
    ) -> Daemon {
        let socket = dir.join("ployzd.sock");
        let contract = ContractDescription {
            attest: None,
            machine_id: MachineId::random(),
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: "fixture".into(),
            capabilities: capabilities
                .iter()
                .map(|capability| CapabilityName::parse(*capability).unwrap())
                .collect(),
            sealing: None,
        };
        let machine_id = contract.machine_id;
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = requests.clone();
        let recoveries = Arc::new(Mutex::new(Vec::new()));
        let seen = recoveries.clone();
        let has_bucket = Arc::new(AtomicBool::new(false));
        let bucket = has_bucket.clone();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let keeps = kept.clone();
        let wrapped_under = Arc::new(Mutex::new(None::<RecoveryCode>));
        let runtime = unix_daemon_describing(&socket, contract, move |body| {
            counted.fetch_add(1, Ordering::SeqCst);
            let seen = seen.clone();
            let has_bucket = bucket.clone();
            let keeps = keeps.clone();
            let wrapped_under = wrapped_under.clone();
            async move {
                if let RpcRequestBody::Inspect(_) = body {
                    return Ok(RpcResponse::from(inspected(machine_id, held)));
                }
                if let RpcRequestBody::KeepKeyCopy(request) = body {
                    keeps.lock().unwrap().push(request);
                    return Ok(RpcResponse::from(if has_bucket.load(Ordering::SeqCst) {
                        KeyCopyKept::Written
                    } else {
                        KeyCopyKept::NoBucket
                    }));
                }
                if let RpcRequestBody::WrapSealingKey(request) = body {
                    if !capabilities.contains(&WRAP_SEALING_KEY_CAPABILITY) {
                        return Err(tonic::Status::unimplemented(WRAP_SEALING_KEY_CAPABILITY));
                    }
                    *wrapped_under.lock().unwrap() = Some(request.code);
                    return Ok(RpcResponse::from(SealingKeyWrapped {
                        public_key: held,
                        backup: wrapped_backup(),
                    }));
                }
                let RpcRequestBody::RecoverSealingKey(request) = body else {
                    panic!("unexpected request: {body:?}");
                };
                if !capabilities.contains(&RECOVER_SEALING_KEY_CAPABILITY) {
                    return Err(tonic::Status::unimplemented(RECOVER_SEALING_KEY_CAPABILITY));
                }
                let backup = match &request.from {
                    ployz_core::CopyFrom::Sent { backup } => Some(backup.clone()),
                    ployz_core::CopyFrom::Seed | ployz_core::CopyFrom::Bucket { .. } => None,
                };
                seen.lock().unwrap().push(backup.clone());
                let wrapped = wrapped_under.lock().unwrap().clone();
                let opens = match (&backup, seed) {
                    (Some(sent), _) if *sent == wrapped_backup() => match wrapped {
                        Some(code) => String::from_utf8(code.as_bytes().to_vec()).unwrap(),
                        None => return Ok(refused(RecoveryRefusal::WrongCode)),
                    },
                    (Some(_), _) => CODE.to_owned(),
                    (None, Some(seed)) => seed.to_owned(),
                    (None, None) => return Ok(refused(RecoveryRefusal::NoBackup)),
                };
                if request.code.as_bytes() != opens.as_bytes() {
                    return Ok(refused(RecoveryRefusal::WrongCode));
                }
                Ok(RpcResponse::from(SealingKeyRecovered { public_key: held }))
            }
        });
        Daemon {
            socket,
            machine_id,
            requests,
            recoveries,
            has_bucket,
            kept,
            _runtime: runtime,
        }
    }

    fn inspected(id: MachineId, held: SealingPublicKey) -> ployz_core::MachineDetails {
        ployz_core::MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id,
            public_key: ployz_core::WireGuardPublicKey([3; 32]),
            machine: None,
            phase: ployz_core::LocalMachinePhase::Participating,
            advertised_endpoints: Vec::new(),
            rtts: Vec::new(),
            management_clients: Vec::new(),
            passkeys: Vec::new(),
            storage: None,
            upgrade: None,
            telemetry: None,
            token: None,
            sealing: Some(ployz_core::Sealing::Held { public_key: held }),
            founding: Default::default(),
            grants: Vec::new(),
        }
    }

    /// Refused the way ployzd's `recovery_error` answers: an error payload, not a gRPC status.
    fn refused(refusal: RecoveryRefusal) -> RpcResponse {
        RpcResponse::from(
            ployz_core::RpcError::caused(
                RpcErrorCode::InvalidArgument,
                &std::io::Error::other("refused"),
            )
            .with_details(refusal.to_details()),
        )
    }

    fn config_dir(cloud: Option<&str>, contexts: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = dir.path().join("config.yaml");
        std::fs::write(&config, contexts).unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        if let Some(cloud) = cloud {
            let stored = json!({
                "state": "signed_in",
                "cloud": cloud,
                "token": "session-token",
                "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
                "organization": { "id": "o1", "slug": "acme" },
            });
            std::fs::write(dir.path().join("cloud.json"), stored.to_string()).unwrap();
        }
        dir
    }

    fn root(dir: &Path, connect: Option<&Path>, tail: &[&str]) -> ArgMatches {
        let config = dir.join("config.yaml");
        let mut arguments = vec!["ployz", "--ployz-config", config.to_str().unwrap()];
        let socket;
        if let Some(connect) = connect {
            socket = format!("unix://{}", connect.display());
            arguments.push("--connect");
            arguments.push(&socket);
        }
        arguments.extend(tail);
        crate::cli::command()
            .try_get_matches_from(arguments)
            .unwrap()
    }

    #[test]
    fn signed_in_a_backup_list_enters_through_cloud() {
        let asked = Arc::new(Mutex::new(0));
        let counted = asked.clone();
        let url = fake_cloud(move |route, _| match route {
            "POST /api/cli/server-access" => {
                *counted.lock().unwrap() += 1;
                (200, json!({ "connections": [], "unreachable": [] }))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&url), "");
        std::fs::remove_file(dir.path().join("config.yaml")).unwrap();
        let list = root(dir.path(), None, &["backup", "list"]);
        let _mode = ui::test_mode(true);
        let (result, _) = ui::captured(|| super::super::backup::list(&list, ui::Answer::granted()));
        let error = result.unwrap_err();
        assert!(error.to_string().contains("no Servers"), "{error}");
        assert_eq!(*asked.lock().unwrap(), 1);
    }

    #[test]
    fn a_direct_only_verb_without_a_config_names_connect() {
        let cloud = cloud(|route, _| panic!("unexpected {route}"));
        let dir = config_dir(Some(&cloud.url), "");
        std::fs::remove_file(dir.path().join("config.yaml")).unwrap();
        let url = "https://account.r2.cloudflarestorage.com/backups";
        for (tail, verb) in [
            (&["backup", "add", url][..], "ployz backup add"),
            (&["backup", "adopt", url][..], "ployz backup adopt"),
            (&["recover"][..], "ployz recover"),
        ] {
            let root = root(dir.path(), None, tail);
            let Err(error) = runtime().unwrap().block_on(dial(leaf_matches(&root), verb)) else {
                panic!("{verb} dialed without a connection");
            };
            assert_eq!(
                error.report().code,
                RpcErrorCode::InvalidArgument,
                "{error}"
            );
            assert!(error.to_string().contains("--connect"), "{error}");
        }
        assert!(cloud.routes().is_empty());
    }

    fn rotate_json(root: &ArgMatches) -> (Result<ui::Done, Error>, Option<Value>) {
        let _mode = ui::test_mode(true);
        ui::captured(|| rotate(root, ui::Answer::granted()))
    }

    fn recover_json(root: &ArgMatches, stdin: &str) -> (Result<ui::Done, Error>, Option<Value>) {
        let _mode = ui::test_mode(true);
        ui::captured(|| recover_from(root, Cursor::new(stdin.to_owned()), ui::Answer::granted()))
    }

    fn dashless(code: &str) -> String {
        code.chars().filter(|symbol| *symbol != '-').collect()
    }

    #[test]
    fn rotate_prints_one_code_once_cloud_confirms_the_digest() {
        let cloud = cloud(|route, body| match route {
            "POST /api/cli/sealing/recovery" => (200, recovery_row(key(1), None)),
            "POST /api/cli/sealing/rotate" => {
                (200, json!({ "digest": digest_of(body), "generation": 2 }))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);
        // A signed-out rotate stamps the bucket's copy with the time, so this one must outrank it.
        let before = super::super::backup::now_secs();

        let (result, printed) = rotate_json(&root);

        result.unwrap();
        let printed = printed.unwrap();
        let code = dashless(printed.get("recoveryCode").unwrap().as_str().unwrap());
        RecoveryCode::parse(&code).unwrap();
        assert_eq!(printed.get("publicKey"), Some(&json!(key(1))));
        let rotate = cloud.body_of("POST /api/cli/sealing/rotate");
        assert_eq!(rotate.get("organizationId"), Some(&json!("o1")));
        assert_eq!(rotate.get("currentDigest"), Some(&json!("current-digest")));
        assert_eq!(rotate.get("publicKey"), Some(&json!(key(1))));
        assert_eq!(rotate.get("backup"), Some(&json!(wrapped_backup())));
        let kept = daemon.kept.lock().unwrap();
        assert!(
            !kept.is_empty()
                && kept
                    .iter()
                    .all(|kept| kept.generation >= before && kept.backup == wrapped_backup()),
            "{kept:?}"
        );
        cloud.never_saw(&code);
    }

    #[test]
    fn rotate_refuses_before_any_call_when_no_one_would_see_the_code() {
        // Off a terminal the opt-in is not enough, and on one plain --json is not.
        for (json, terminal, tail) in [
            (false, false, ROTATE),
            (true, true, &["recovery", "rotate"][..]),
            (
                false,
                false,
                &[
                    "recovery",
                    "export",
                    "sealing.backup",
                    "--show-recovery-code",
                ][..],
            ),
            (true, true, &["recovery", "export", "sealing.backup"][..]),
        ] {
            let cloud = cloud(|route, _| panic!("unexpected {route}"));
            let dir = config_dir(Some(&cloud.url), "");
            let daemon = daemon(dir.path(), key(1), true);
            let root = root(dir.path(), Some(&daemon.socket), tail);
            let _mode = ui::test_mode(json);

            let (result, printed) = ui::captured(|| {
                if tail.contains(&"export") {
                    export_for(&root, terminal, ui::Answer::granted())
                } else {
                    rotate_for(&root, terminal, ui::Answer::granted())
                }
            });

            let error = result.unwrap_err();
            assert!(printed.is_none());
            assert_eq!(error.report().code, RpcErrorCode::InvalidArgument);
            assert!(
                error.to_string().contains("--json --show-recovery-code"),
                "{error}"
            );
            assert!(cloud.routes().is_empty());
            assert_eq!(daemon.requests.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn rotate_prints_no_code_when_another_rotation_won() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => (200, recovery_row(key(1), None)),
            "POST /api/cli/sealing/rotate" => (409, json!({ "error": "stale" })),
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Conflict);
        assert!(error.to_string().contains(ROTATE_AGAIN), "{error}");
    }

    #[test]
    fn rotate_prints_no_code_when_cloud_lost_the_reply() {
        for reply in [
            (200, json!({ "stored": true })),
            (500, json!({ "error": "internal" })),
            (503, json!({ "error": "unavailable" })),
        ] {
            let cloud = cloud(move |route, _| match route {
                "POST /api/cli/sealing/recovery" => (200, recovery_row(key(1), None)),
                "POST /api/cli/sealing/rotate" => reply.clone(),
                other => panic!("unexpected {other}"),
            });
            let dir = config_dir(Some(&cloud.url), "");
            let daemon = daemon(dir.path(), key(1), true);
            let root = root(dir.path(), Some(&daemon.socket), ROTATE);

            let (result, printed) = rotate_json(&root);

            let error = result.unwrap_err();
            assert!(printed.is_none());
            assert_eq!(error.report().code, RpcErrorCode::Unavailable);
            assert!(error.to_string().contains("didn't confirm"), "{error}");
            assert!(error.to_string().contains(ROTATE_AGAIN), "{error}");
        }
    }

    #[test]
    fn rotate_prints_no_code_when_cloud_stored_another_backup() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => (200, recovery_row(key(1), None)),
            "POST /api/cli/sealing/rotate" => {
                (200, json!({ "digest": "someone else's", "generation": 2 }))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Unavailable);
        assert!(error.to_string().contains(ROTATE_AGAIN), "{error}");
    }

    #[test]
    fn rotate_refuses_a_server_holding_another_key_than_cloud_backs_up() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => (200, recovery_row(key(2), None)),
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Conflict);
        assert!(error.to_string().contains("nothing was rotated"), "{error}");
        assert_eq!(cloud.routes(), ["POST /api/cli/sealing/recovery"]);
    }

    #[test]
    fn rotate_is_not_available_while_the_route_is_dark() {
        let cloud = cloud(|_, _| (404, json!({ "error": "not found" })));
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Unavailable);
        assert!(error.to_string().contains("isn't available"), "{error}");
    }

    #[test]
    fn rotate_names_a_server_whose_daemon_cannot_wrap() {
        let cloud = cloud(|route, _| panic!("unexpected {route}"));
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = advertising(
            dir.path(),
            key(1),
            Some(CODE),
            &[RECOVER_SEALING_KEY_CAPABILITY],
        );
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Unsupported, "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "Server {} needs a newer daemon for ployz recovery rotate. Update ployzd there, then run it again.",
                daemon.machine_id
            )
        );
        assert!(cloud.routes().is_empty());
        assert_eq!(daemon.requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn signed_out_rotate_moves_the_buckets_copy_without_cloud() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), true);
        daemon.has_bucket.store(true, Ordering::SeqCst);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);
        let before = super::super::backup::now_secs();

        let (result, printed) = rotate_json(&root);

        result.unwrap();
        let printed = printed.unwrap();
        RecoveryCode::parse(&dashless(
            printed.get("recoveryCode").unwrap().as_str().unwrap(),
        ))
        .unwrap();
        let kept = daemon.kept.lock().unwrap();
        let [kept] = kept.as_slice() else {
            panic!("expected one KeepKeyCopy: {kept:?}");
        };
        assert_eq!(kept.backup, wrapped_backup());
        assert!(kept.generation >= before, "{}", kept.generation);
    }

    #[test]
    fn signed_out_rotate_without_a_bucket_prints_no_code() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(dir.path(), Some(&daemon.socket), ROTATE);

        let (result, printed) = rotate_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Conflict);
        assert!(error.to_string().contains("nothing was rotated"), "{error}");
        assert!(
            error.to_string().contains("ployz recovery export"),
            "{error}"
        );
    }

    fn export_json(root: &ArgMatches) -> (Result<ui::Done, Error>, Option<Value>) {
        let _mode = ui::test_mode(true);
        ui::captured(|| export(root, ui::Answer::granted()))
    }

    fn exported_code(printed: Option<Value>) -> String {
        dashless(
            printed
                .unwrap()
                .get("recoveryCode")
                .unwrap()
                .as_str()
                .unwrap(),
        )
    }

    #[test]
    fn an_exported_file_is_owner_only_and_opens_only_under_its_code() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), false);
        let file = dir.path().join("sealing.backup");
        let path = file.to_str().unwrap();
        let export_root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recovery", "export", path, "--show-recovery-code"],
        );

        let (result, printed) = export_json(&export_root);

        result.unwrap();
        let code = exported_code(printed);
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&file).unwrap(), wrapped_backup().as_bytes());
        let recover_root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--file", path, "--code-stdin"],
        );

        let (wrong, printed) = recover_json(&recover_root, "ZYXWVUTSRQPONMLKJIHGFEDCBA");
        assert!(printed.is_none());
        assert_eq!(
            wrong.unwrap_err().to_string(),
            "That recovery code is wrong."
        );

        let (result, printed) = recover_json(&recover_root, &code);
        result.unwrap();
        assert_eq!(printed.unwrap(), json!({ "publicKey": key(1) }));
        assert_eq!(
            *daemon.recoveries.lock().unwrap(),
            [Some(wrapped_backup()), Some(wrapped_backup())]
        );
    }

    #[test]
    fn a_second_export_to_the_same_path_keeps_the_first_file() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), false);
        let file = dir.path().join("sealing.backup");
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &[
                "recovery",
                "export",
                file.to_str().unwrap(),
                "--show-recovery-code",
            ],
        );
        export_json(&root).0.unwrap();
        let first = std::fs::read(&file).unwrap();
        let requests = daemon.requests.load(Ordering::SeqCst);

        let (result, printed) = export_json(&root);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Conflict);
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(std::fs::read(&file).unwrap(), first);
        assert_eq!(daemon.requests.load(Ordering::SeqCst), requests);
    }

    #[test]
    fn recover_refuses_a_corrupt_file_before_reaching_the_server() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), false);
        let file = dir.path().join("sealing.backup");
        for bytes in [Vec::new(), vec![1; BACKUP_LEN - 1], vec![1; BACKUP_LEN + 1]] {
            std::fs::write(&file, &bytes).unwrap();
            let root = root(
                dir.path(),
                Some(&daemon.socket),
                &["recover", "--file", file.to_str().unwrap(), "--code-stdin"],
            );

            let (result, printed) = recover_json(&root, CODE);

            let error = result.unwrap_err();
            assert!(printed.is_none());
            assert_eq!(error.report().code, RpcErrorCode::InvalidArgument);
            assert!(
                error.to_string().contains("isn't a Sealing Key backup"),
                "{error}"
            );
        }
        assert_eq!(daemon.requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn recover_opens_the_backup_the_server_kept() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, printed) = recover_json(&root, "abcde-fghij-klmno-pqrst-uvwxyz\n");

        result.unwrap();
        assert_eq!(printed.unwrap(), json!({ "publicKey": key(1) }));
        assert_eq!(*daemon.recoveries.lock().unwrap(), [None]);
    }

    #[test]
    fn recover_from_the_seed_needs_no_usable_cloud_sign_in() {
        for (code, opened) in [(CODE, true), ("ZYXWVUTSRQPONMLKJIHGFEDCBA", false)] {
            let dir = config_dir(None, "");
            std::fs::write(dir.path().join("cloud.json"), "not a sign-in").unwrap();
            let daemon = daemon(dir.path(), key(1), true);
            let root = root(
                dir.path(),
                Some(&daemon.socket),
                &["recover", "--code-stdin"],
            );

            let (result, printed) = recover_json(&root, code);

            if opened {
                result.unwrap();
                assert_eq!(printed.unwrap(), json!({ "publicKey": key(1) }));
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "That recovery code is wrong."
                );
            }
            assert_eq!(*daemon.recoveries.lock().unwrap(), [None]);
        }
    }

    #[test]
    fn recover_retries_with_clouds_backup_when_the_server_has_none() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => {
                (200, recovery_row(key(1), Some(cloud_backup_bytes())))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), false);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, printed) = recover_json(&root, CODE);

        result.unwrap();
        assert_eq!(printed.unwrap(), json!({ "publicKey": key(1) }));
        assert_eq!(
            *daemon.recoveries.lock().unwrap(),
            [None, Some(cloud_backup_bytes())]
        );
        assert_eq!(
            cloud
                .body_of("POST /api/cli/sealing/recovery")
                .get("organizationId"),
            Some(&json!("o1"))
        );
        cloud.never_saw(CODE);
    }

    #[test]
    fn recover_opens_clouds_backup_when_the_code_was_rotated_past_the_seed() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => {
                (200, recovery_row(key(1), Some(cloud_backup_bytes())))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = seeded_under(dir.path(), key(1), Some("ZYXWVUTSRQPONMLKJIHGFEDCBA"));
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, printed) = recover_json(&root, CODE);

        result.unwrap();
        assert_eq!(printed.unwrap(), json!({ "publicKey": key(1) }));
        assert_eq!(
            *daemon.recoveries.lock().unwrap(),
            [None, Some(cloud_backup_bytes())]
        );
        cloud.never_saw(CODE);
    }

    #[test]
    fn recover_names_a_wrong_code_that_opens_neither_backup() {
        let cloud = cloud(|route, _| match route {
            "POST /api/cli/sealing/recovery" => {
                (200, recovery_row(key(1), Some(cloud_backup_bytes())))
            }
            other => panic!("unexpected {other}"),
        });
        let dir = config_dir(Some(&cloud.url), "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );
        let wrong = "ZYXWVUTSRQPONMLKJIHGFEDCBA";

        let (result, printed) = recover_json(&root, wrong);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.to_string(), "That recovery code is wrong.");
        assert_eq!(
            *daemon.recoveries.lock().unwrap(),
            [None, Some(cloud_backup_bytes())]
        );
        cloud.never_saw(wrong);
    }

    #[test]
    fn recover_has_nothing_to_open_when_neither_side_kept_a_backup() {
        for reply in [(200, recovery_row(key(1), None)), (404, json!({}))] {
            let cloud = cloud(move |_, _| reply.clone());
            let dir = config_dir(Some(&cloud.url), "");
            let daemon = daemon(dir.path(), key(1), false);
            let root = root(
                dir.path(),
                Some(&daemon.socket),
                &["recover", "--code-stdin"],
            );

            let (result, printed) = recover_json(&root, CODE);

            let error = result.unwrap_err();
            assert!(printed.is_none());
            assert_eq!(error.report().code, RpcErrorCode::Conflict);
            assert!(
                error.to_string().contains("Nothing to recover from"),
                "{error}"
            );
        }
    }

    #[test]
    fn recover_asks_for_a_sign_in_before_it_can_use_clouds_backup() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), false);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, _) = recover_json(&root, CODE);

        let error = result.unwrap_err();
        assert_eq!(error.report().code, RpcErrorCode::Unauthenticated);
        assert!(
            error
                .hints()
                .contains(&Hint::Next("ployz login".to_owned()))
        );
    }

    #[test]
    fn recover_names_a_server_whose_daemon_cannot_recover() {
        let dir = config_dir(None, "");
        let daemon = advertising(
            dir.path(),
            key(1),
            Some(CODE),
            &[WRAP_SEALING_KEY_CAPABILITY],
        );
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, printed) = recover_json(&root, CODE);

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(error.report().code, RpcErrorCode::Unsupported, "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "Server {} needs a newer daemon for ployz recover. Update ployzd there, then run it again.",
                daemon.machine_id
            )
        );
        assert_eq!(daemon.requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn recover_names_a_wrong_code() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, printed) = recover_json(&root, "ZYXWVUTSRQPONMLKJIHGFEDCBA");

        let error = result.unwrap_err();
        assert!(printed.is_none());
        assert_eq!(
            error.report().code,
            RpcErrorCode::InvalidArgument,
            "{error}"
        );
        assert_eq!(error.to_string(), "That recovery code is wrong.");
        assert!(matches!(error.hints().as_slice(), [Hint::Retry(_)]));
    }

    #[test]
    fn recover_rejects_a_code_longer_than_stdin_allows() {
        let dir = config_dir(None, "");
        let daemon = daemon(dir.path(), key(1), true);
        let root = root(
            dir.path(),
            Some(&daemon.socket),
            &["recover", "--code-stdin"],
        );

        let (result, _) = recover_json(&root, &"A".repeat(CODE_LIMIT + 1));

        let error = result.unwrap_err();
        assert_eq!(
            error.report().code,
            RpcErrorCode::InvalidArgument,
            "{error}"
        );
        assert!(error.to_string().contains("more than 256 B"), "{error}");
        assert!(daemon.recoveries.lock().unwrap().is_empty());
    }

    #[test]
    fn neither_verb_runs_through_cloud() {
        let contexts = format!(
            "current_context: prod\ncontexts:\n  prod:\n    connections:\n      - management: ployz1:{}\n",
            "A".repeat(CAPABILITY_LEN)
        );
        let cloud = cloud(|route, _| panic!("unexpected {route}"));
        let dir = config_dir(Some(&cloud.url), &contexts);
        for tail in [ROTATE, &["recover", "--code-stdin"][..]] {
            let root = root(dir.path(), None, tail);

            let (result, printed) = if tail.first() == Some(&"recover") {
                recover_json(&root, CODE)
            } else {
                rotate_json(&root)
            };

            let error = result.unwrap_err();
            assert!(printed.is_none());
            assert_eq!(
                error.report().code,
                RpcErrorCode::InvalidArgument,
                "{error}"
            );
            assert!(
                error.to_string().contains("doesn't run through Cloud"),
                "{error}"
            );
        }
        assert!(cloud.routes().is_empty());
    }

    #[test]
    fn the_code_has_no_argument() {
        let arguments: Vec<_> = recover_command(Command::new("recover"))
            .get_arguments()
            .filter(|argument| argument.get_id().as_str().contains("code"))
            .map(|argument| {
                (
                    argument.get_id().to_string(),
                    argument.get_action().takes_values(),
                )
            })
            .collect();
        assert_eq!(arguments, [("code-stdin".to_owned(), false)]);
        assert!(verbs::find("recover").is_some());
        assert!(verbs::find("recovery rotate").is_some());
    }

    #[test]
    fn a_person_sees_the_code_once_and_nowhere_else() {
        // The code goes to the process's real stdout, so read it from a child run.
        const CHILD: &str = "PLOYZ_RECOVERY_ROTATE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let cloud = cloud(|route, body| match route {
                "POST /api/cli/sealing/recovery" => (200, recovery_row(key(1), None)),
                "POST /api/cli/sealing/rotate" => {
                    (200, json!({ "digest": digest_of(body), "generation": 2 }))
                }
                other => panic!("unexpected {other}"),
            });
            let dir = config_dir(Some(&cloud.url), "");
            let daemon = daemon(dir.path(), key(1), true);
            let root = root(dir.path(), Some(&daemon.socket), &["recovery", "rotate"]);
            ui::init(false, ui::Color::Never);
            rotate_for(&root, true, ui::Answer::granted()).unwrap();
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "handlers::recovery::tests::a_person_sees_the_code_once_and_nowhere_else",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let codes: Vec<_> = stdout
            .lines()
            .filter(|line| line.contains("Recovery code"))
            .map(|line| dashless(line.rsplit(' ').next().unwrap()))
            .collect();
        let [code] = codes.as_slice() else {
            panic!("expected one code line on stdout: {stdout}");
        };
        RecoveryCode::parse(code).unwrap();
        assert!(!stderr.contains(code.as_str()), "{stderr}");
        assert!(stderr.contains(KEEP_THE_CODE), "{stderr}");
    }
}
