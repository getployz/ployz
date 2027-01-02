use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use clap::{ArgMatches, Command};
use ployz_client::lost::Copies;
use ployz_core::{
    BackupsChanged, BucketAccess, BucketBackups, BucketContents, CHANGE_BACKUPS_CAPABILITY,
    ChangeBackupsRequest, ClusterBackups, Hint, InspectRequest, KeyCopy,
    LIST_BUCKET_BACKUPS_CAPABILITY, ListBucketBackupsRequest, Namespace, PlatformPurpose,
    READ_BUCKET_RECORD_CAPABILITY, ReadBucketRecordRequest, RecoveryCode, RpcErrorCode,
    SET_BACKUP_BUCKET_CAPABILITY, SealingKeyBackup, SealingPublicKey, ServiceName,
    SetBackupBucketRequest, VolumeBirth, VolumeOrigin, WRAP_SEALING_KEY_CAPABILITY,
    authority::{
        BackupApproval, BackupChange, BackupEdit, BucketApproval, BucketPlace, BucketRecord,
        Signed, Signer, SignerKey, Timestamp, bucket,
    },
    backup::{BucketCredentials, Tier},
    op,
};
use serde_json::{Value, json};

use super::authoring::acting_as_agent;
use super::volume::switch::mounted;
use super::{Error, joined, leaf_matches, place, recovery, route, runtime, volume};
use crate::cli::{base, positional, switch, value};
use crate::cloud::account::Credential;
use crate::cluster::{Call, Wait};
use crate::connect::Client;
use crate::enrollment::recovery::{KEEP_THE_CODE, shows_code, wrap_sealing_key};
use crate::ui::{self, Cell, Fields, Table};

const ADD_BUCKET: &str = "ployz backup add https://<endpoint>/<bucket>";
const STDIN_LIMIT: usize = 2048;
const NO_ONE_SEES_THE_CODE: &str = "No terminal to show the new recovery code; no bucket was \
     added. Run it in a terminal, or pass --json --show-recovery-code.";

pub(super) fn group(command: Command) -> Command {
    base(command, "Back up Volumes to your S3 buckets")
}

fn bucket_args(command: Command) -> Command {
    command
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
    bucket_args(place::scoped(
        base(command, "Add a bucket, or add a backup to a Volume")
            .long_about(
                "With a bucket's URL, adds it to this Cluster. Its credentials are sealed to the \
                 Sealing Key, and it gets a copy of that key under your recovery code; a Cluster \
                 without one gets a new recovery code, printed once. This runs on the Server or \
                 over --connect; never through Cloud. With Volume names, backs those up to a \
                 bucket from then on. Nothing restarts.",
            )
            .arg(
                positional("target", true)
                    .num_args(1..)
                    .help("A bucket, as https://<endpoint>/<bucket>, or the Volumes to back up"),
            )
            .arg(
                value("bucket", None)
                    .value_name("BUCKET")
                    .help("The bucket to back the Volumes up to [default: the only one]"),
            ),
    ))
    .arg(switch("show-recovery-code", None).help("Print a new recovery code under --json"))
}

pub(super) fn remove_command(command: Command) -> Command {
    place::scoped(
        base(command, "Remove a Volume's backup, or a bucket")
            .long_about(
                "With Volume names, stops backing those up. Their backups can still be restored \
                 until each one's kept-until date. With a bucket's URL, stops using a bucket no \
                 Volume is backed up to; what it holds stays in it.",
            )
            .arg(
                positional("target", true)
                    .num_args(1..)
                    .help("The Volumes, or a bucket as https://<endpoint>/<bucket>"),
            ),
    )
}

pub(super) fn adopt_command(command: Command) -> Command {
    bucket_args(
        base(command, "Use a bucket another Cluster backed up to")
            .long_about(
                "After ployz recover --bucket, signs the bucket's record again for this Cluster \
                 so its Servers restore from it and can back up to it. Runs on the Server or \
                 over --connect; never through Cloud.",
            )
            .arg(positional("url", true).help("The bucket, as https://<endpoint>/<bucket>")),
    )
}

pub(super) fn list_command(command: Command) -> Command {
    base(
        command,
        "List the backups in this Cluster's buckets, newest first",
    )
    .long_about(
        "Lists every backup the buckets hold, including those of deleted Volumes, until Ployz \
         prunes them. Restore one with ployz volume restore VOLUME --from BACKUP.",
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
    let targets = targets(matches);
    let url = match targets.as_slice() {
        [url] if names_bucket(url) => url,
        _ if targets.iter().any(|target| names_bucket(target)) => {
            return Err(Error::usage("Add one bucket at a time, without Volumes."));
        }
        _ => return volume::backup::add(root, &targets, out),
    };
    if matches.contains_id("bucket") {
        return Err(Error::usage(
            "--bucket picks a bucket for Volumes. Leave it out to add this one.",
        ));
    }
    let signer = device_signer(root)?;
    let access = access_at(matches, url, stdin)?;
    let place = BucketPlace {
        endpoint: access.endpoint.clone(),
        bucket: access.bucket.clone(),
    };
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
        let listed = standing(&mut client, "ployz backup add").await?;
        let sealed = serde_json::to_vec(&access.credentials).map_err(Error::command)?;
        let record = BucketRecord {
            cluster,
            generation: next_generation(&listed),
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
        let another = listed.buckets.iter().any(|bucket| bucket.place != place);
        if from_cloud.is_none() && another {
            match set_bucket(&mut client, &signer, &record, KeyCopy::OtherBucket).await {
                Err(error) if error.report().code == RpcErrorCode::NotFound => {}
                set => return Ok((set?, None)),
            }
        }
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
        let set = set_bucket(&mut client, &signer, &record, KeyCopy::Wrapped { backup, generation }).await?;
        Ok::<_, Error>((set, made))
    })?;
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
    ui::hint(&Hint::Next("ployz backup add VOLUME".to_owned()));
    Ok(done)
}

pub(super) fn remove(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let targets = targets(matches);
    let url = match targets.as_slice() {
        [url] if names_bucket(url) => url,
        _ if targets.iter().any(|target| names_bucket(target)) => {
            return Err(Error::usage(
                "Remove one bucket at a time, without Volumes.",
            ));
        }
        _ => return volume::backup::remove(root, &targets, out),
    };
    person_only()?;
    let typed = place_at(url)?;
    let signer = device_signer(root)?;
    let changed = runtime()?.block_on(async {
        let context = matches.get_one::<String>("context").map(String::as_str);
        let mut client = route::connect_full(matches, context).await?;
        let listed = standing(&mut client, "ployz backup rm").await?;
        let place = picked(&listed, Some(url))?;
        change(
            &mut client,
            &signer,
            &listed,
            BackupEdit::RemoveBucket(place),
        )
        .await
    })?;
    Ok(out.done(
        &json!({ "removed": typed, "generation": changed.generation }),
        format!(
            "Removed {}. Its backups stay in it, but Ployz no longer lists or restores them.",
            typed.bucket
        ),
    )?)
}

fn targets(matches: &ArgMatches) -> Vec<String> {
    (matches.get_many::<String>("target").into_iter().flatten())
        .cloned()
        .collect()
}

fn names_bucket(target: &str) -> bool {
    target.contains('/')
}

pub(super) fn person_only() -> Result<(), Error> {
    match acting_as_agent() {
        true => Err(Error::from(ployz_core::RpcError::approval_required(
            "Changing backups needs a person to run it. Nothing changed.",
        ))),
        false => Ok(()),
    }
}

pub(super) fn picked(listed: &ClusterBackups, typed: Option<&str>) -> Result<BucketPlace, Error> {
    let places: Vec<_> = listed.buckets.iter().map(|bucket| &bucket.place).collect();
    let valid = || Hint::Valid(places.iter().map(|place| label(listed, place)).collect());
    if places.is_empty() {
        return Err(Error::conflict("This Cluster has no backup bucket yet.")
            .hint(Hint::Next(ADD_BUCKET.to_owned())));
    }
    let Some(typed) = typed else {
        return match places.as_slice() {
            [only] => Ok((*only).clone()),
            _ => Err(Error::choice_required("Name the bucket with --bucket.").hint(valid())),
        };
    };
    let at = place_at(typed).ok();
    let named: Vec<_> = (places.iter())
        .filter(|place| place.bucket == typed || at.as_ref() == Some(**place))
        .collect();
    match named.as_slice() {
        [only] => Ok((**only).clone()),
        [] => Err(Error::not_found(format!("This Cluster has no bucket {typed}.")).hint(valid())),
        _ => Err(Error::choice_required(format!(
            "More than one bucket is named {typed}. Name it by its URL."
        ))
        .hint(valid())),
    }
}

pub(super) fn label(listed: &ClusterBackups, place: &BucketPlace) -> String {
    let same = (listed.buckets.iter()).filter(|other| other.place.bucket == place.bucket);
    match same.count() > 1 {
        true => format!("{}{}", place.endpoint, place.bucket),
        false => place.bucket.clone(),
    }
}

fn next_generation(listed: &ClusterBackups) -> u64 {
    now_secs().max(listed.generation + 1)
}

pub(super) async fn change(
    client: &mut Client,
    signer: &Signer,
    listed: &ClusterBackups,
    edit: BackupEdit,
) -> Result<BackupsChanged, Error> {
    recovery::require(client, CHANGE_BACKUPS_CAPABILITY, "ployz backup").await?;
    let change = BackupChange {
        cluster: cluster_key(client).await?,
        generation: next_generation(listed),
        edit,
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(signer.public().into()),
    };
    let approval = BackupApproval::Signed(Signed::sign(&change, signer).map_err(Error::command)?);
    Ok(client
        .call::<op::ChangeBackups>(
            ChangeBackupsRequest { approval },
            Call::converging().waiting(Wait::standard()),
        )
        .await?)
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
        let listed = standing(&mut client, "ployz backup adopt").await?;
        record.generation = (record.generation + 1).max(next_generation(&listed));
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
        matches
            .try_get_one::<String>("context")
            .ok()
            .flatten()
            .map(String::as_str),
    ))?;
    let (listed, named) = runtime.block_on(async {
        let listed = listed(&mut client, "ployz backup list").await?;
        let mut named = match read(&listed)
            .all(|(_, held)| held.volumes.is_empty() && held.unread.is_empty())
        {
            true => BTreeMap::new(),
            false => named(&mut client).await,
        };
        for of in &listed.named {
            named.entry(of.volume).or_insert_with(|| Of {
                namespace: of.namespace.clone(),
                name: of.name.clone(),
                services: BTreeSet::new(),
            });
        }
        Ok::<_, Error>((listed, named))
    })?;
    let now = chrono::Utc::now();
    let mut table = Table::new(
        [
            "VOLUME",
            "MOUNTED BY",
            "ENVIRONMENT",
            "BUCKET",
            "TIER",
            "TAKEN",
            "KEPT UNTIL",
            "SIZE LIMIT",
            "DIGEST",
        ],
        match listed.buckets.is_empty() {
            true => format!("No backup bucket yet. Add one: {ADD_BUCKET}"),
            false
                if unread(&listed).next().is_some()
                    || read(&listed).any(|(_, held)| !held.unread.is_empty()) =>
            {
                "No backups Ployz could read.".to_owned()
            }
            false => "No backups yet. Add one to a Volume: ployz backup add VOLUME".to_owned(),
        },
    );
    let at = |seconds: u64| {
        i64::try_from(seconds)
            .ok()
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
    };
    let held = read(&listed)
        .flat_map(|(place, held)| held.volumes.iter().map(move |volume| (place, volume)));
    for (place, volume) in held {
        let bucket = label(&listed, place);
        let origin = volume.volume.to_string();
        let (name, services, environment) = match named.get(&volume.volume) {
            Some(of) => {
                let services: Vec<_> = of.services.iter().collect();
                (
                    of.name.as_str(),
                    joined(&services),
                    of.namespace.to_string(),
                )
            }
            None => (
                origin.get(..12).unwrap_or(&origin),
                String::new(),
                String::new(),
            ),
        };
        for backup in &volume.backups {
            table.row([
                Cell::from(name.to_owned()),
                Cell::from(services.clone()),
                Cell::from(environment.clone()),
                Cell::from(bucket.clone()),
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
    let mut body = json!(listed);
    let buckets = body.get_mut("buckets").and_then(Value::as_array_mut);
    for (shown, bucket) in buckets.into_iter().flatten().zip(&listed.buckets) {
        let BucketContents::Read(held) = &bucket.contents else {
            continue;
        };
        let volumes = held.volumes.iter().map(|volume| &volume.volume);
        let unread = held.unread.iter().map(|volume| &volume.volume);
        for (at, origins) in [
            ("/contents/volumes", volumes.collect::<Vec<_>>()),
            ("/contents/unread", unread.collect()),
        ] {
            let shown = shown.pointer_mut(at).and_then(Value::as_array_mut);
            for (shown, origin) in shown.into_iter().flatten().zip(origins) {
                if let Some(shown) = shown.as_object_mut() {
                    shown.insert("of".to_owned(), json!(named.get(origin)));
                }
            }
        }
    }
    let done = out.list(&body, &table)?;
    for (place, why) in unread(&listed) {
        ui::warn(format!("{} couldn't be read: {why}", label(&listed, place)));
    }
    let name = |volume: &VolumeOrigin| {
        (named.get(volume)).map_or_else(|| volume.to_string(), |of| of.name.clone())
    };
    for unread in read(&listed).flat_map(|(_, held)| &held.unread) {
        let name = name(&unread.volume);
        ui::warn(format!("{name}'s backups couldn't be read: {}", unread.why));
    }
    for failed in &listed.failed {
        let name = name(&failed.volume);
        let ago = at(failed.at).map_or_else(String::new, |at| ui::ago(at, now));
        ui::warn(format!(
            "The last backup of {name} failed {ago}: {}",
            failed.reason
        ));
    }
    Ok(done)
}

pub(super) fn read(
    listed: &ClusterBackups,
) -> impl Iterator<Item = (&BucketPlace, &BucketBackups)> {
    listed
        .buckets
        .iter()
        .filter_map(|bucket| match &bucket.contents {
            BucketContents::Read(held) => Some((&bucket.place, held)),
            BucketContents::NotAsked | BucketContents::Unread { .. } => None,
        })
}

pub(super) fn unread(listed: &ClusterBackups) -> impl Iterator<Item = (&BucketPlace, &str)> {
    listed
        .buckets
        .iter()
        .filter_map(|bucket| match &bucket.contents {
            BucketContents::Unread { why } => Some((&bucket.place, why.as_str())),
            BucketContents::NotAsked | BucketContents::Read(_) => None,
        })
}

/// The Volume a backup is of, by name, and the Services that mount it.
#[derive(Debug, Eq, PartialEq, serde::Serialize)]
struct Of {
    namespace: Namespace,
    name: String,
    services: BTreeSet<ServiceName>,
}

/// Every Volume the Servers can name: those their Services mount, those a Server that is gone
/// ran them on, by the copies the others keep of its specs, and those a Server still holds. A
/// backup's Volume is the digest of its birth, so only its own birth names it. A read that
/// fails leaves the names out.
async fn named(client: &mut Client) -> BTreeMap<VolumeOrigin, Of> {
    let Ok(live) = ployz_client::patch::read_live(client).await else {
        return BTreeMap::new();
    };
    let kept = Copies::read(client, &live).await;
    let held = client.list_volumes(&live.machines).await;
    let running = live.namespaces().flat_map(|namespace| {
        let base = live.base(namespace);
        let specs = base.services().flat_map(|(.., specs)| specs.to_vec());
        specs.collect::<Vec<_>>()
    });
    let specs = running.chain(kept.specs().cloned());
    let mounts = specs.flat_map(|spec| {
        (mounted(&spec.to_requested()).into_iter())
            .map(|mounted| (mounted.volume.birth, Some(spec.name.clone())))
            .collect::<Vec<_>>()
    });
    let holds = (held.successes.iter())
        .flat_map(|listing| &listing.value.incarnations)
        .filter_map(|entry| Some((entry.birth.clone()?, None)));
    by_origin(mounts.chain(holds))
}

fn by_origin(
    births: impl IntoIterator<Item = (VolumeBirth, Option<ServiceName>)>,
) -> BTreeMap<VolumeOrigin, Of> {
    let mut named = BTreeMap::new();
    for (birth, service) in births {
        let Ok(origin) = VolumeOrigin::of(&birth) else {
            continue;
        };
        let of = named.entry(origin).or_insert_with(|| Of {
            namespace: birth.namespace,
            name: birth.name,
            services: BTreeSet::new(),
        });
        of.services.extend(service);
    }
    named
}

pub(super) async fn listed(client: &mut Client, verb: &str) -> Result<ClusterBackups, Error> {
    ask(client, verb, false).await
}

pub(super) async fn standing(client: &mut Client, verb: &str) -> Result<ClusterBackups, Error> {
    ask(client, verb, true).await
}

async fn ask(
    client: &mut Client,
    verb: &str,
    without_backups: bool,
) -> Result<ClusterBackups, Error> {
    recovery::require(client, LIST_BUCKET_BACKUPS_CAPABILITY, verb).await?;
    Ok(client
        .call::<op::ListBucketBackups>(
            ListBucketBackupsRequest { without_backups },
            Call::read().while_answering(),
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
            Call::converging().waiting(Wait::standard()),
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

pub(super) fn device_signer(root: &ArgMatches) -> Result<Signer, Error> {
    let key = crate::device::key::path(&super::config_path(root)?);
    match crate::device::key::load(&key)? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no device key, so it can't sign a change to your backups.",
        )),
    }
}

pub(super) fn now_secs() -> u64 {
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
    let BucketPlace { endpoint, bucket } = place_at(url)?;
    Ok(BucketAccess {
        endpoint,
        bucket,
        region: region.to_owned(),
        credentials,
    })
}

fn place_at(url: &str) -> Result<BucketPlace, Error> {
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
    Ok(BucketPlace {
        endpoint,
        bucket: (*bucket).to_owned(),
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
