use std::io::Read;

use clap::{ArgMatches, Command};
use ployz_core::{
    BucketAccess, BucketBackups, InspectRequest, KeyCopy, LIST_BUCKET_BACKUPS_CAPABILITY,
    ListBucketBackupsRequest, PlatformPurpose, READ_BUCKET_RECORD_CAPABILITY,
    ReadBucketRecordRequest, RecoveryCode, RpcErrorCode, SET_BACKUP_BUCKET_CAPABILITY,
    SealingKeyBackup, SealingPublicKey, SetBackupBucketRequest, WRAP_SEALING_KEY_CAPABILITY,
    authority::{BucketApproval, BucketRecord, Signed, Signer, SignerKey, Timestamp, bucket},
    backup::{BucketCredentials, Tier},
    op,
};
use serde_json::json;

use super::{Error, leaf_matches, recovery, route, runtime};
use crate::cli::{base, positional, switch, value};
use crate::cloud::account::Credential;
use crate::cluster::{Call, Wait};
use crate::connect::{BACKUP_LISTING_TIMEOUT, Client};
use crate::enrollment::recovery::{KEEP_THE_CODE, shows_code, wrap_sealing_key};
use crate::ui::{self, Cell, Fields, Table};

const STDIN_LIMIT: usize = 2048;
const NO_ONE_SEES_THE_CODE: &str = "No terminal to show the new recovery code; no bucket was \
     added. Run it in a terminal, or pass --json --show-recovery-code.";

pub(super) fn group(command: Command) -> Command {
    base(command, "Back up Volumes to an S3 bucket")
}

fn bucket_args(command: Command) -> Command {
    command
        .arg(positional("url", true).help("The bucket, as https://<endpoint>/<bucket>"))
        .arg(
            value("bucket-region", None)
                .default_value("auto")
                .help("The bucket's region"),
        )
        .arg(
            switch("credentials-stdin", None)
                .help("Read the access key ID and the secret access key from stdin, one per line"),
        )
}

pub(super) fn add_command(command: Command) -> Command {
    bucket_args(
        base(command, "Back up this Cluster's Volumes to an S3 bucket").long_about(
            "Signs a bucket record with this computer's Device key and hands it to the Server, \
             which keeps the credentials sealed to the Sealing Key. The bucket also gets a copy \
             of the Sealing Key under your recovery code; a Cluster without one gets a new \
             recovery code, printed once. Runs on the Server or over --connect; never through \
             Cloud.",
        ),
    )
    .arg(switch("show-recovery-code", None).help("Print a new recovery code under --json"))
}

pub(super) fn adopt_command(command: Command) -> Command {
    bucket_args(
        base(command, "Use a bucket another Cluster backed up to").long_about(
            "After ployz recover --bucket, signs the bucket's record again for this Cluster so \
             its Servers back up to it and restore from it. Runs on the Server or over \
             --connect; never through Cloud.",
        ),
    )
}

pub(super) fn list_command(command: Command) -> Command {
    base(
        command,
        "List the backups in this Cluster's bucket, newest first",
    )
    .long_about(
        "Lists every backup the bucket holds, including those of deleted Volumes, until Ployz \
         prunes them. Restore one with ployz volume restore --backup DIGEST --into NAME.",
    )
}

pub(super) fn add(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    add_from(root, std::io::stdin(), ui::stdout_is_terminal(), out)
}

fn add_from(
    root: &ArgMatches,
    stdin: impl Read,
    stdout_is_terminal: bool,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let signer = device_signer(root)?;
    let access = access(matches, stdin)?;
    let runtime = runtime()?;
    let credential = route::signed_in(&runtime, matches).ok().flatten();
    let mut client = runtime.block_on(recovery::dial(matches, "ployz backup add"))?;
    runtime.block_on(recovery::require(
        &mut client,
        SET_BACKUP_BUCKET_CAPABILITY,
        "ployz backup add",
    ))?;
    let (set, made) = runtime.block_on(async {
        let cluster = cluster_key(&mut client).await?;
        let from_cloud = match &credential {
            Some(credential) => cloud_copy(credential, cluster).await?,
            None => None,
        };
        let (backup, generation, made) = match from_cloud {
            Some((backup, generation)) => (backup, Some(generation), None),
            None => {
                if !shows_code(
                    matches.get_flag("show-recovery-code"),
                    ui::json(),
                    stdout_is_terminal,
                ) {
                    return Err(Error::usage(NO_ONE_SEES_THE_CODE));
                }
                recovery::require(&mut client, WRAP_SEALING_KEY_CAPABILITY, "ployz backup add")
                    .await?;
                let code = RecoveryCode::generate();
                let wrapped = wrap_sealing_key(&mut client, &code).await?;
                if wrapped.public_key != cluster {
                    return Err(Error::conflict(
                        "The Server wrapped a Sealing Key other than its Cluster's; no bucket was added.",
                    ));
                }
                (wrapped.backup, None, Some(code))
            }
        };
        let sealed = serde_json::to_vec(&access.credentials).map_err(Error::command)?;
        let record = BucketRecord {
            cluster,
            generation: now_secs(),
            endpoint: access.endpoint,
            bucket: access.bucket,
            region: access.region,
            credentials: ployz_core::seal_platform(
                &cluster,
                PlatformPurpose::BackupBucket,
                &sealed,
            )
            .map_err(Error::command)?,
            issued_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
        };
        let set = set_bucket(&mut client, &signer, &record, KeyCopy::Wrapped { backup, generation }).await?;
        Ok::<_, Error>((set, made))
    })?;
    let url = url(matches);
    let revealed = made.as_ref().map(RecoveryCode::reveal);
    let code = revealed.as_ref().map(|code| code.as_str());
    let body = json!({
        "bucket": url,
        "generation": set.generation,
        "digest": set.digest,
        "recoveryCode": code,
    });
    let mut fields = Fields::new()
        .field("Bucket", url)
        .field("Generation", set.generation.to_string());
    if let Some(code) = code {
        fields = fields.field("Recovery code", code);
    }
    let done = out.fields(&body, &fields)?;
    if revealed.is_some() && !ui::json() {
        ui::note(KEEP_THE_CODE);
    }
    Ok(done)
}

pub(super) fn adopt(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    adopt_from(root, std::io::stdin(), out)
}

fn adopt_from(root: &ArgMatches, stdin: impl Read, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let signer = device_signer(root)?;
    let access = access(matches, stdin)?;
    let runtime = runtime()?;
    let mut client = runtime.block_on(recovery::dial(matches, "ployz backup adopt"))?;
    runtime.block_on(recovery::require(
        &mut client,
        READ_BUCKET_RECORD_CAPABILITY,
        "ployz backup adopt",
    ))?;
    let set = runtime.block_on(async {
        let cluster = cluster_key(&mut client).await?;
        let read = client
            .call::<op::ReadBucketRecord>(
                ReadBucketRecordRequest { bucket: access },
                Call::read().waiting(Wait::standard()),
            )
            .await?;
        let mut record = bucket::installed(&read.approval, cluster)
            .map_err(|refused| {
                Error::conflict(format!(
                    "The bucket's record isn't this Cluster's ({refused}); nothing was adopted."
                ))
            })?
            .record;
        record.generation = (record.generation + 1).max(now_secs());
        record.issued_at = Timestamp::now();
        record.signer = SignerKey::Device(signer.public().into());
        set_bucket(&mut client, &signer, &record, KeyCopy::InBucket).await
    })?;
    let url = url(matches);
    out.fields(
        &json!({ "bucket": url, "generation": set.generation, "digest": set.digest }),
        &Fields::new()
            .field("Bucket", url)
            .field("Generation", set.generation.to_string()),
    )
    .map_err(Into::into)
}

pub(super) fn list(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let runtime = runtime()?;
    let mut client = runtime.block_on(route::connect(
        matches,
        super::volume::snapshot::context(matches),
    ))?;
    let listed = runtime.block_on(listed(&mut client, "ployz backup list"))?;
    let now = chrono::Utc::now();
    let mut table = Table::new(
        [
            "VOLUME",
            "TIER",
            "TAKEN",
            "KEPT UNTIL",
            "SIZE LIMIT",
            "DIGEST",
        ],
        "No backups in the bucket yet.".to_owned(),
    );
    let at = |seconds: u64| {
        i64::try_from(seconds)
            .ok()
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
    };
    for volume in &listed.volumes {
        let origin = volume.volume.to_string();
        for backup in &volume.backups {
            table.row([
                Cell::from(origin.get(..12).unwrap_or(&origin).to_owned()),
                Cell::from(tier(backup.tier)),
                Cell::from(at(backup.snapped).map_or_else(String::new, |at| ui::ago(at, now))),
                Cell::from(
                    at(backup.kept_until)
                        .map_or_else(String::new, |at| at.format("%-d %b %H:%M").to_string()),
                ),
                Cell::from(super::shared::disk::size(backup.bound)),
                Cell::from(backup.manifest.to_string()),
            ]);
        }
    }
    let done = out.list(&json!(listed), &table)?;
    if !ui::json() {
        for failed in &listed.failed {
            ui::warn(format!(
                "The last backup of {} failed {}: {}",
                failed.name,
                at(failed.at).map_or_else(String::new, |at| ui::ago(at, now)),
                failed.reason
            ));
        }
    }
    Ok(done)
}

pub(crate) async fn listed(client: &mut Client, verb: &str) -> Result<BucketBackups, Error> {
    recovery::require(client, LIST_BUCKET_BACKUPS_CAPABILITY, verb).await?;
    Ok(client
        .call::<op::ListBucketBackups>(
            ListBucketBackupsRequest {},
            Call::read().budget(BACKUP_LISTING_TIMEOUT),
        )
        .await?)
}

const fn tier(tier: Tier) -> &'static str {
    match tier {
        Tier::Hourly => "hourly",
        Tier::Daily => "daily",
        Tier::Weekly => "weekly",
        Tier::Monthly => "monthly",
    }
}

async fn set_bucket(
    client: &mut Client,
    signer: &Signer,
    record: &BucketRecord,
    key_copy: KeyCopy,
) -> Result<ployz_core::BackupBucketSet, Error> {
    let approval = BucketApproval::Signed(Signed::sign(record, signer).map_err(Error::command)?);
    Ok(client
        .call::<op::SetBackupBucket>(
            SetBackupBucketRequest { approval, key_copy },
            Call::keyed().waiting(Wait::standard()),
        )
        .await?)
}

async fn cluster_key(client: &mut Client) -> Result<SealingPublicKey, Error> {
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    details
        .sealing
        .and_then(ployz_core::Sealing::held_key)
        .ok_or_else(|| {
            Error::conflict(
                "This Server holds no Sealing Key yet. After losing every Server, recover it first: ployz recover --bucket",
            )
        })
}

async fn cloud_copy(
    credential: &Credential,
    cluster: SealingPublicKey,
) -> Result<Option<(SealingKeyBackup, u64)>, Error> {
    let organization = crate::cloud::account::acting_in(credential).await?;
    let Some(row) = recovery::recovery_row(credential, &organization.id).await? else {
        return Ok(None);
    };
    if row.public_key != cluster {
        return Err(Error::conflict(
            "Cloud backs up a Sealing Key other than this Server's; no bucket was added.",
        ));
    }
    Ok(row.backup.map(|backup| (backup, row.generation)))
}

fn device_signer(root: &ArgMatches) -> Result<Signer, Error> {
    let key = crate::device::key::path(&super::config_path(root)?);
    match crate::device::key::load(&key)? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no device key, so it can't sign a backup bucket.",
        )),
    }
}

fn now_secs() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

fn url(matches: &ArgMatches) -> String {
    matches
        .get_one::<String>("url")
        .cloned()
        .unwrap_or_default()
}

fn access(matches: &ArgMatches, stdin: impl Read) -> Result<BucketAccess, Error> {
    access_at(matches, &url(matches), stdin)
}

pub(super) fn access_at(
    matches: &ArgMatches,
    url: &str,
    stdin: impl Read,
) -> Result<BucketAccess, Error> {
    let credentials = if matches.get_flag("credentials-stdin") {
        let [access_key_id, secret_access_key] = stdin_lines(stdin, "--credentials-stdin")?;
        BucketCredentials {
            access_key_id,
            secret_access_key,
        }
    } else {
        prompted_credentials("--credentials-stdin")?
    };
    bucket_at(
        url,
        matches
            .get_one::<String>("bucket-region")
            .map_or("auto", String::as_str),
        credentials,
    )
}

pub(super) fn bucket_at(
    url: &str,
    region: &str,
    credentials: BucketCredentials,
) -> Result<BucketAccess, Error> {
    let parsed = url::Url::parse(url)
        .map_err(|_| Error::usage("Name the bucket as https://<endpoint>/<bucket>."))?;
    if parsed.scheme() != "https" {
        return Err(Error::usage("The bucket's URL must start with https://."));
    }
    let segments = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect::<Vec<_>>())
        .unwrap_or_default();
    let [bucket] = segments.as_slice() else {
        return Err(Error::usage(
            "Name the bucket as https://<endpoint>/<bucket>.",
        ));
    };
    let mut endpoint = parsed.clone();
    endpoint.set_path("");
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    Ok(BucketAccess {
        endpoint,
        bucket: (*bucket).to_owned(),
        region: region.to_owned(),
        credentials,
    })
}

pub(super) fn prompted_credentials(flag: &str) -> Result<BucketCredentials, Error> {
    let ask = |question: &str| {
        ui::secret(
            question,
            |why| {
                Error::coded(
                    RpcErrorCode::Unauthenticated,
                    format!(
                        "Ployz can't ask for the bucket's credentials, as {why}. Pipe them with {flag}."
                    ),
                )
            },
            "Cancelled. Nothing changed.",
        )
    };
    Ok(BucketCredentials {
        access_key_id: ask("Access key ID")?,
        secret_access_key: ask("Secret access key")?,
    })
}

pub(super) fn stdin_lines<const N: usize>(
    stdin: impl Read,
    flag: &str,
) -> Result<[String; N], Error> {
    let bytes = super::read_bounded(stdin, STDIN_LIMIT)
        .map_err(|error| {
            Error::caused(
                RpcErrorCode::InvalidArgument,
                format!("Could not read {flag} from stdin"),
                error,
            )
        })?
        .ok_or_else(|| {
            Error::usage(format!(
                "stdin holds more than {}",
                ployz_core::Bytes(STDIN_LIMIT as u64).exact()
            ))
        })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::usage(format!("What {flag} read from stdin isn't UTF-8")))?;
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    lines
        .try_into()
        .map_err(|_| Error::usage(format!("{flag} reads {N} lines from stdin, one value each")))
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
