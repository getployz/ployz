//! Docker v1 Volume plugin backed by bounded ZFS datasets.

use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::{fs::PermissionsExt, net::UnixListener as StdUnixListener},
    path::Path,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, header::CONTENT_TYPE},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::net::UnixListener;
use tower_service::Service;

mod adopt;
mod arrived;
mod capacity;
mod close;
mod copy;
mod departure;
mod error;
mod handoff;
mod holders;
mod inspect;
mod marks;
mod mirror;
mod origin;
mod pool;
mod readonly;
mod removal;
mod restore;
mod seed;
mod send_point;
mod size;
mod slot;
mod snapshots;
mod storage;
mod transfer;
mod trash;

use crate::{
    dataset_layout::VolumeName,
    volume_copy::{
        ADOPT_ROUTE, ARRIVED_ROUTE, BACKUP_KEEP_ROUTE, BACKUP_RECEIVE_ROUTE, BACKUP_SINCE_ROUTE,
        BACKUP_SNAP_ROUTE, CUT_ROUTE, DESTROY_ROUTE, FORGET_ROUTE, HANDOFF_ROUTE, INSPECT_ROUTE,
        MIRROR_BATON_ROUTE, MIRROR_HOLD_ROUTE, MIRROR_HOLDS_ROUTE, MIRROR_LAND_ROUTE,
        MIRROR_POINT_ROUTE, MIRROR_PULL_ROUTE, MIRROR_START_ROUTE, MIRROR_STOP_ROUTE,
        PREVIEW_CLOSE_ROUTE, PULL_ROUTE, READONLY_ROUTE, SEND_POINT_ROUTE, SNAPSHOT_LIST_ROUTE,
        SNAPSHOT_ROUTE, SNAPSHOT_TAKE_ROUTE, SNAPSHOT_TICK_ROUTE, STORAGE_DEMOTE_ROUTE,
        STORAGE_INSPECT_ROUTE, STORAGE_PREPARE_ROUTE, STORAGE_SEAL_ROUTE, TRASH_EMPTY_ROUTE,
        TRASH_LIST_ROUTE, TRASH_RESTORE_INTO_ROUTE, TRASH_RESTORE_ROUTE, TRASH_SWEEP_ROUTE,
        VOLUME_INSPECT_ROUTE, VOLUME_SEED_COPY_ROUTE, VOLUME_SEED_ROUTE, VOLUME_SIZE_SET_ROUTE,
        VOLUME_STATUSES_ROUTE, VOLUME_USAGE_ROUTE, WRITER_ROUTE,
    },
};
use error::PluginError;
use storage::{CapacityAdmission, Dataset, VolumeStorage, checked_command, checked_output};

type Result<T> = std::result::Result<T, PluginError>;

/// Why the plugin closes a connection instead of answering the request.
///
/// Docker keeps a Volume's stored labels only when `VolumeDriver.Get` fails as a
/// `net.Error`; any answer, even an error, reads as "no such Volume" (moby `lookupVolume`).
#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
struct HangUp(String);

impl IntoResponse for HangUp {
    fn into_response(self) -> Response {
        let mut response = Response::default();
        response.extensions_mut().insert(self);
        response
    }
}

#[derive(Deserialize)]
struct CreateRequest {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Opts", default)]
    options: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct VolumeRequest {
    #[serde(rename = "Name")]
    name: String,
}

#[derive(Serialize)]
struct ErrorResponse {
    #[serde(rename = "Err")]
    error: String,
}

#[derive(Serialize)]
struct MountResponse {
    #[serde(rename = "Mountpoint")]
    mountpoint: String,
    #[serde(rename = "Err")]
    error: String,
}

/// The listener the plugin serves and, when it bound the path itself, its claim on it.
#[derive(Debug)]
pub struct PluginSocket {
    pub claim: Option<fs::File>,
    pub listener: StdUnixListener,
}

/// Takes the listener `ployz-volume-plugin.socket` passed, or else claims and binds
/// `path` here (the local testkit runs without systemd). A socket left at `path` is
/// replaced only when nothing serves it and this user owns it.
///
/// # Errors
///
/// Returns [`io::ErrorKind::AddrInUse`] when another process holds the claim or
/// serves `path`, and an error when the inherited socket is invalid, `path` holds
/// something this plugin must not replace, or binding fails.
pub fn listener(path: &Path) -> io::Result<PluginSocket> {
    if let Some(listener) = crate::socket_activation::inherited_unix_listener()? {
        return Ok(PluginSocket {
            claim: None,
            listener,
        });
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let claim = crate::socket_activation::claim_socket_path(path)?;
    crate::socket_activation::remove_stale_socket(path)?;
    let listener = StdUnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o660))?;
    Ok(PluginSocket {
        claim: Some(claim),
        listener,
    })
}

/// Serves the Docker Volume plugin on its Unix listener.
///
/// # Errors
///
/// Returns an error when the listener cannot become asynchronous or serving fails.
pub async fn run(
    listener: StdUnixListener,
    data_dir: &std::path::Path,
    run_dir: &std::path::Path,
    disconnected: impl Fn(ployz_core::ManagementAddress) -> crate::volume_send::Removal
    + Send
    + Sync
    + 'static,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    serve(
        UnixListener::from_std(listener)?,
        VolumeStorage::new(data_dir, run_dir, std::sync::Arc::new(disconnected)),
    )
    .await
}

/// The path the router serves a route the daemon calls by name.
fn at(route: &str) -> String {
    format!("/{route}")
}

async fn serve(listener: UnixListener, storage: VolumeStorage) -> io::Result<()> {
    let router = Router::new()
        .route("/Plugin.Activate", post(activate))
        .route(&at(STORAGE_INSPECT_ROUTE), post(capacity::inspect))
        .route(&at(STORAGE_PREPARE_ROUTE), post(capacity::prepare))
        .route(&at(STORAGE_DEMOTE_ROUTE), post(departure::demote))
        .route(&at(STORAGE_SEAL_ROUTE), post(departure::seal))
        .route(&at(VOLUME_INSPECT_ROUTE), post(inspect::inspect))
        .route(&at(VOLUME_STATUSES_ROUTE), post(removal::statuses))
        .route(&at(VOLUME_SEED_ROUTE), post(seed::seed_volume))
        .route(&at(VOLUME_SEED_COPY_ROUTE), post(seed::seed_copy))
        .route(&at(VOLUME_SIZE_SET_ROUTE), post(size::set_volume_size))
        .route(&at(INSPECT_ROUTE), post(copy::inspect))
        .route(&at(CUT_ROUTE), post(copy::cut))
        .route(&at(SNAPSHOT_ROUTE), post(copy::snapshot))
        .route(&at(FORGET_ROUTE), post(copy::forget))
        .route(&at(WRITER_ROUTE), post(copy::writer))
        .route(&at(PULL_ROUTE), post(copy::pull))
        .route(&at(DESTROY_ROUTE), post(copy::destroy))
        .route(&at(HANDOFF_ROUTE), post(handoff::route))
        .route(&at(SEND_POINT_ROUTE), post(send_point::send_point))
        .route(&at(SNAPSHOT_TAKE_ROUTE), post(snapshots::take))
        .route(&at(SNAPSHOT_LIST_ROUTE), post(snapshots::list))
        .route(&at(READONLY_ROUTE), post(readonly::readonly))
        .route(&at(ARRIVED_ROUTE), post(arrived::arrived))
        .route(&at(ADOPT_ROUTE), post(adopt::adopt))
        .route(&at(MIRROR_START_ROUTE), post(mirror::start))
        .route(&at(MIRROR_STOP_ROUTE), post(mirror::stop))
        .route(&at(MIRROR_PULL_ROUTE), post(mirror::pull))
        .route(&at(MIRROR_POINT_ROUTE), post(mirror::point))
        .route(&at(MIRROR_HOLD_ROUTE), post(mirror::hold))
        .route(&at(MIRROR_HOLDS_ROUTE), post(mirror::holds))
        .route(&at(MIRROR_LAND_ROUTE), post(mirror::land))
        .route(&at(MIRROR_BATON_ROUTE), post(mirror::baton))
        .route(&at(VOLUME_USAGE_ROUTE), post(mirror::usage))
        .route(&at(SNAPSHOT_TICK_ROUTE), post(snapshots::tick))
        .route(&at(BACKUP_SNAP_ROUTE), post(snapshots::backup_snap))
        .route(&at(BACKUP_SINCE_ROUTE), post(snapshots::backup_since))
        .route(&at(BACKUP_KEEP_ROUTE), post(snapshots::backup_keep))
        .route(&at(BACKUP_RECEIVE_ROUTE), post(restore::receive))
        .route(&at(TRASH_LIST_ROUTE), post(trash::list))
        .route(&at(TRASH_RESTORE_ROUTE), post(trash::restore))
        .route(&at(TRASH_RESTORE_INTO_ROUTE), post(trash::restore_into))
        .route(&at(TRASH_EMPTY_ROUTE), post(trash::empty))
        .route(&at(TRASH_SWEEP_ROUTE), post(trash::sweep))
        .route(&at(PREVIEW_CLOSE_ROUTE), post(close::close))
        .route("/VolumeDriver.Create", post(create))
        .route("/VolumeDriver.Remove", post(removal::remove))
        .route("/VolumeDriver.Get", post(removal::get))
        .route("/VolumeDriver.List", post(removal::list))
        .route("/VolumeDriver.Mount", post(mount))
        .route("/VolumeDriver.Unmount", post(unmount))
        .route("/VolumeDriver.Path", post(mount))
        .route("/VolumeDriver.Capabilities", post(capabilities))
        .layer(middleware::from_fn(legacy_plugin_json))
        .with_state(storage);
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::error!(error = %ployz_core::error_chain::inline(&error), "Volume plugin could not accept a connection");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let router = router.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request| answer(router.clone(), request));
            if let Err(error) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
            {
                tracing::debug!(error = %ployz_core::error_chain::inline(&error), "Volume plugin connection ended");
            }
        });
    }
}

/// Fails the service for a [`HangUp`] response: hyper then closes without writing one.
async fn answer(
    mut router: Router,
    request: hyper::Request<Incoming>,
) -> std::result::Result<Response, HangUp> {
    let route = request.uri().path().to_owned();
    let Ok(mut response) = router.call(request).await;
    match response.extensions_mut().remove::<HangUp>() {
        Some(hang_up) => {
            tracing::warn!(%route, reason = %hang_up, "Volume plugin hung up without answering");
            Err(hang_up)
        }
        None => Ok(response),
    }
}

async fn legacy_plugin_json(mut request: Request, next: Next) -> Response {
    request
        .headers_mut()
        .entry(CONTENT_TYPE)
        .or_insert(HeaderValue::from_static("application/json"));
    next.run(request).await
}

async fn activate() -> Json<serde_json::Value> {
    Json(serde_json::json!({"Implements":["VolumeDriver"]}))
}

async fn create(
    State(storage): State<VolumeStorage>,
    Json(request): Json<CreateRequest>,
) -> Json<ErrorResponse> {
    let result = match request.name.parse::<VolumeName>() {
        Ok(name) => storage.create(&name, &request.options).await,
        Err(error) => Err(error.into()),
    };
    error_response(result)
}

fn error_response(result: Result<()>) -> Json<ErrorResponse> {
    Json(ErrorResponse {
        error: result
            .err()
            .map(|error| ployz_core::error_chain::inline(&error))
            .unwrap_or_default(),
    })
}

async fn mount(
    State(storage): State<VolumeStorage>,
    Json(request): Json<VolumeRequest>,
) -> Json<MountResponse> {
    let result = match request.name.parse::<VolumeName>() {
        Ok(name) => storage.mountpoint(&name).await,
        Err(error) => Err(error.into()),
    };
    mount_response(result)
}

fn mount_response(result: Result<String>) -> Json<MountResponse> {
    match result {
        Ok(mountpoint) => Json(MountResponse {
            mountpoint,
            error: String::new(),
        }),
        Err(error) => Json(MountResponse {
            mountpoint: String::new(),
            error: ployz_core::error_chain::inline(&error),
        }),
    }
}

async fn unmount(Json(_request): Json<VolumeRequest>) -> Json<ErrorResponse> {
    Json(ErrorResponse {
        error: String::new(),
    })
}

async fn capabilities() -> Json<serde_json::Value> {
    Json(serde_json::json!({"Capabilities":{"Scope":"local"}}))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use serde_json::{Value, json};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{UnixListener, UnixStream},
    };

    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn dataset_missing_usage_is_not_zero() {
        assert!(Dataset::parse("tank/ployz/data\t1073741824\t-\t/data\tyes\toff", "tank").is_err());
    }

    fn test_dir() -> TestDir {
        let test = TestDir::new("ployzd-volume-plugin");
        fs::create_dir(&test.0).unwrap();
        test
    }

    fn commands(test: &TestDir) -> String {
        fs::read_to_string(test.0.join("commands")).unwrap_or_default()
    }

    fn property(test: &TestDir, dataset: &str, property: &str) -> Option<String> {
        fs::read_to_string(test.0.join("props").join(dataset).join(property))
            .ok()
            .map(|value| value.trim_end().to_owned())
    }

    /// The Trash entries in the fake Pool `tank`, as dataset names.
    fn trashed(test: &TestDir) -> Vec<String> {
        let mut entries: Vec<String> = fs::read_dir(test.0.join("trash"))
            .map(|entries| {
                entries
                    .map(|entry| {
                        let id = entry.unwrap().file_name();
                        format!("tank/ployz-trash/{}", id.to_string_lossy())
                    })
                    .collect()
            })
            .unwrap_or_default();
        entries.sort();
        entries
    }

    /// The Trash ID drawn from `byte` repeated.
    fn trash_id(byte: u8) -> String {
        ployz_core::TrashId::from_bytes([byte; 16]).to_string()
    }

    /// Puts an entry of `name`, taken from `place` at sweep hour `hour`, in the fake
    /// Pool's Trash, with a copy under it when `fs`; returns its dataset.
    fn plant_trash(
        test: &TestDir,
        id: &str,
        name: &str,
        place: &str,
        hour: u64,
        fs: bool,
    ) -> String {
        let entry = format!("tank/ployz-trash/{id}");
        fs::create_dir_all(test.0.join("trash").join(id)).unwrap();
        if fs {
            fs::write(test.0.join("trash").join(id).join("fs"), "").unwrap();
        }
        for (property, value) in [
            ("ployz:trash-name", name.to_owned()),
            ("ployz:trash-place", place.to_owned()),
            ("ployz:trash-was", "canmount=-".to_owned()),
            ("ployz:trashed-hour", hour.to_string()),
            ("ployz:trashed-at", "1700000000".to_owned()),
            ("canmount", "off".to_owned()),
            ("refquota", "1073741824".to_owned()),
        ] {
            let directory = test.0.join("props").join(&entry);
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join(property), format!("{value}\n")).unwrap();
        }
        entry
    }

    /// The one Trash entry in the fake Pool, which must have been taken from `place`.
    fn trashed_one(test: &TestDir, place: &str) -> String {
        let [entry] = &trashed(test)[..] else {
            panic!("one Trash entry: {:?}", trashed(test));
        };
        assert_eq!(
            property(test, entry, "ployz:trash-place").as_deref(),
            Some(place),
            "{entry}"
        );
        assert_eq!(property(test, entry, "canmount").as_deref(), Some("off"));
        entry.clone()
    }

    fn snapshot_names(test: &TestDir, dataset: &str) -> Vec<String> {
        property(test, dataset, "snapshots")
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(['@', '\t']).nth(1).unwrap().to_owned())
            .collect()
    }

    #[path = "close_tests.rs"]
    mod close_tests;

    #[path = "remove_tests.rs"]
    mod remove_tests;

    #[path = "first_pool_tests.rs"]
    mod first_pool_tests;

    #[path = "capacity_tests.rs"]
    mod capacity_tests;

    #[path = "fake_zfs.rs"]
    mod fake_zfs;

    #[path = "dataset_safety_tests.rs"]
    mod dataset_safety_tests;

    #[path = "inspect_tests.rs"]
    mod inspect_tests;

    #[path = "inspect_race_tests.rs"]
    mod inspect_race_tests;

    #[path = "slot_tests.rs"]
    mod slot_tests;

    #[path = "departure_tests.rs"]
    mod departure_tests;

    #[path = "adopt_tests.rs"]
    mod adopt_tests;
    #[path = "copy_tests.rs"]
    mod copy_tests;
    mod handoff_tests;
    #[path = "holders_tests.rs"]
    mod holders_tests;
    mod marks_tests;
    mod seed_tests;
    mod size_tests;
    mod trash_tests;

    use fake_zfs::{USABLE_POOL, begun, fake_zfs, fake_zfs_seeding};

    #[tokio::test]
    async fn docker_can_create_and_mount_a_bounded_volume() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        assert_eq!(
            post(
                &socket,
                "/VolumeDriver.Create",
                json!({"Name":"data","Opts":{"size":"1g"}}),
            )
            .await,
            json!({"Err":""})
        );
        assert_eq!(
            post(
                &socket,
                "/VolumeDriver.Mount",
                json!({"Name":"data","ID":"container"}),
            )
            .await,
            json!({"Mountpoint":"/var/lib/ployz-volumes/data","Err":""})
        );

        let log = fs::read_to_string(test.0.join("commands")).unwrap();
        assert!(log.contains(
            "zfs create -o canmount=off -o mountpoint=/var/lib/ployz-volumes tank/ployz"
        ));
        assert!(log.contains("zfs create -o refquota=1073741824 tank/ployz/data"));
        assert!(log.contains("zfs mount tank/ployz/data"));
        assert!(!log.contains("recordsize"));
        server.abort();
    }

    #[tokio::test]
    async fn without_systemd_a_restarted_plugin_binds_its_socket_and_departs_a_machine_without_zfs()
    {
        let test = test_dir();
        let socket = test.0.join("plugins/ployz.sock");
        drop(listener(&socket).unwrap());
        let PluginSocket {
            claim: _claim,
            listener,
        } = listener(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let storage = VolumeStorage::with_programs(test.0.join("no-zpool"), test.0.join("no-zfs"));
        let server = tokio::spawn(serve(UnixListener::from_std(listener).unwrap(), storage));

        assert_eq!(
            post(&socket, "/Storage.Demote", json!(null)).await,
            json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
        );
        server.abort();
    }

    #[test]
    fn without_systemd_the_plugin_refuses_a_socket_another_process_still_serves() {
        let test = test_dir();
        let socket = test.0.join("ployz.sock");
        let live = StdUnixListener::bind(&socket).unwrap();

        let error = listener(&socket).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
        let _client = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        live.set_nonblocking(true).unwrap();
        live.accept()
            .expect("the live listener still owns the path");
    }

    #[test]
    fn a_second_plugin_refuses_the_path_the_first_has_claimed() {
        let test = test_dir();
        let socket = test.0.join("ployz.sock");
        let _first = listener(&socket).unwrap();

        let error = listener(&socket).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
        std::os::unix::net::UnixStream::connect(&socket).expect("the first plugin still serves");
    }

    #[test]
    fn without_systemd_the_plugin_replaces_a_socket_nothing_serves() {
        let test = test_dir();
        let socket = test.0.join("ployz.sock");
        drop(StdUnixListener::bind(&socket).unwrap());

        let _claimed = listener(&socket).unwrap();

        std::os::unix::net::UnixStream::connect(&socket).expect("the plugin serves the path");
    }

    #[tokio::test]
    async fn create_refuses_a_name_whose_writer_is_held_in_its_slot() {
        let test = test_dir();
        fs::write(test.0.join("root"), "").unwrap();
        fs::write(test.0.join("mirror"), "").unwrap();
        fs::write(test.0.join("mirror-fs"), "").unwrap();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        let response = post(
            &socket,
            "/VolumeDriver.Create",
            json!({"Name":"data","Opts":{"size":"1g"}}),
        )
        .await;
        let error = response.get("Err").and_then(Value::as_str).unwrap();
        assert!(error.contains("slot tank/ployz-mirror/data"), "{error}");
        let log = fs::read_to_string(test.0.join("commands")).unwrap_or_default();
        assert!(!log.contains("zfs create"), "{log}");
        server.abort();
    }

    #[tokio::test]
    async fn docker_can_get_and_list_provisioned_volume_usage() {
        let test = test_dir();
        fs::write(test.0.join("root"), "").unwrap();
        fs::write(test.0.join("volume"), "").unwrap();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));
        let volume = json!({
            "Name":"data",
            "Mountpoint":"/var/lib/ployz-volumes/data",
            "Status":{"bound_bytes":1073741824,"used_bytes":966367642,"incarnation":"zfs:1:0"}
        });

        assert_eq!(
            post(&socket, "/VolumeDriver.List", json!({})).await,
            json!({"Volumes":[volume],"Err":""})
        );
        server.abort();
    }

    #[tokio::test]
    async fn docker_driver_accepts_an_exact_internal_byte_bound() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        assert_eq!(
            post(
                &socket,
                "/VolumeDriver.Create",
                json!({"Name":"data","Opts":{"size":"1b"}}),
            )
            .await,
            json!({"Err":""})
        );
        assert!(
            fs::read_to_string(test.0.join("commands"))
                .unwrap()
                .contains("zfs create -o refquota=1 tank/ployz/data")
        );
        server.abort();
    }

    #[tokio::test]
    async fn create_rejects_an_existing_root_with_an_incompatible_mountpoint() {
        let test = test_dir();
        fs::write(test.0.join("root"), "").unwrap();
        fs::write(test.0.join("incompatible-root"), "").unwrap();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        let response = post(
            &socket,
            "/VolumeDriver.Create",
            json!({"Name":"data","Opts":{"size":"1g"}}),
        )
        .await;

        let message = error(&response);
        assert!(message.contains("tank/ployz"));
        assert!(message.contains("/tank/ployz"));
        assert!(message.contains(crate::dataset_layout::MOUNT_ROOT));
        assert!(
            !fs::read_to_string(test.0.join("commands"))
                .unwrap()
                .contains("zfs create")
        );
        server.abort();
    }

    #[tokio::test]
    async fn create_mount_and_remove_reject_a_child_outside_the_managed_root() {
        let test = test_dir();
        fs::write(test.0.join("root"), "").unwrap();
        fs::write(test.0.join("volume"), "").unwrap();
        fs::write(test.0.join("incompatible-volume"), "").unwrap();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        for response in [
            post(
                &socket,
                "/VolumeDriver.Create",
                json!({"Name":"data","Opts":{"size":"1g"}}),
            )
            .await,
            post(
                &socket,
                "/VolumeDriver.Mount",
                json!({"Name":"data","ID":"container"}),
            )
            .await,
            post(&socket, "/VolumeDriver.Remove", json!({"Name":"data"})).await,
        ] {
            let message = error(&response);
            assert!(message.contains("tank/ployz/data"));
            assert!(message.contains("/srv/data"));
            assert!(message.contains("/var/lib/ployz-volumes/data"));
        }
        let log = fs::read_to_string(test.0.join("commands")).unwrap();
        assert!(!log.contains("zfs create"));
        assert!(!log.contains("zfs mount"));
        assert!(!log.contains("zfs destroy"));
        server.abort();
    }

    #[tokio::test]
    async fn invalid_requests_are_rejected_before_zfs_mutation() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        assert!(
            !error(&post(&socket, "/VolumeDriver.Create", json!({"Name":"data"}),).await)
                .is_empty()
        );
        for options in [
            json!({}),
            json!({"size":"0g"}),
            json!({"size":"garbage"}),
            json!({"size":"1024"}),
            json!({"size":"18446744073709551615t"}),
        ] {
            let response = post(
                &socket,
                "/VolumeDriver.Create",
                json!({"Name":"data","Opts":options}),
            )
            .await;
            assert!(!error(&response).is_empty(), "accepted options {options}");
        }
        assert!(
            !error(
                &post(
                    &socket,
                    "/VolumeDriver.Create",
                    json!({"Name":"../data","Opts":{"size":"1g"}}),
                )
                .await
            )
            .is_empty()
        );

        assert!(
            !fs::read_to_string(test.0.join("commands"))
                .unwrap_or_default()
                .contains("zfs create")
        );
        server.abort();
    }

    #[tokio::test]
    async fn create_of_an_existing_volume_at_or_below_its_bound_is_idempotent_and_never_resizes() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));
        let create = |size: &str| json!({"Name":"data","Opts":{"size":size}});

        for size in ["1g", "1024m", "512m"] {
            assert_eq!(
                post(&socket, "/VolumeDriver.Create", create(size)).await,
                json!({"Err":""}),
                "{size}"
            );
        }
        let larger = post(&socket, "/VolumeDriver.Create", create("2g")).await;
        assert!(error(&larger).contains("never grows its bound"), "{larger}");
        let commands = fs::read_to_string(test.0.join("commands")).unwrap();
        assert_eq!(
            commands
                .matches("zfs create -o refquota=1073741824 tank/ployz/data")
                .count(),
            1
        );
        assert_eq!(commands.matches("refquota=").count(), 1, "{commands}");
        server.abort();
    }

    #[tokio::test]
    async fn create_uses_the_same_pool_eligibility_cases_as_observation() {
        for (pools, expected_error) in [
            (USABLE_POOL, None),
            (
                "tank\t4294967296\t0\t4294967296\tONLINE\ton\n",
                Some("won't write to its Pool tank, since it is imported read-only"),
            ),
            (
                "tank\t4294967296\t0\t4294967296\tFAULTED\toff\n",
                Some("won't write to its Pool tank, since it is FAULTED"),
            ),
            (
                "alpha\t4294967296\t0\t4294967296\tONLINE\toff\nbeta\t4294967296\t0\t4294967296\tDEGRADED\toff\n",
                Some("has these attached: alpha (imported), beta (imported)"),
            ),
        ] {
            let test = test_dir();
            let (zpool, zfs) = fake_zfs(&test.0, pools);
            let socket = test.0.join("plugin.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

            let response = post(
                &socket,
                "/VolumeDriver.Create",
                json!({"Name":"data","Opts":{"size":"1g"}}),
            )
            .await;
            match expected_error {
                Some(expected) => assert!(error(&response).contains(expected), "{response}"),
                None => assert_eq!(error(&response), ""),
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn create_rejects_malformed_pool_inspection_before_zfs_mutation() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(
            &test.0,
            "broken\tONLINE\ntank\t4294967296\t0\t4294967296\tONLINE\toff\n",
        );
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        let response = post(
            &socket,
            "/VolumeDriver.Create",
            json!({"Name":"data","Opts":{"size":"1g"}}),
        )
        .await;

        let message = error(&response);
        assert!(message.contains("invalid ZFS Pool output"));
        assert!(message.contains("broken"));
        assert!(
            !fs::read_to_string(test.0.join("commands"))
                .unwrap()
                .contains("zfs create")
        );
        server.abort();
    }

    #[tokio::test]
    async fn plugin_serves_activation_path_unmount_and_local_capabilities() {
        let test = test_dir();
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));

        assert_eq!(
            post(&socket, "/Plugin.Activate", json!({})).await,
            json!({"Implements":["VolumeDriver"]})
        );
        assert_eq!(
            post(&socket, "/VolumeDriver.Capabilities", json!({})).await,
            json!({"Capabilities":{"Scope":"local"}})
        );
        post(
            &socket,
            "/VolumeDriver.Create",
            json!({"Name":"data","Opts":{"size":"1g"}}),
        )
        .await;
        assert_eq!(
            post(&socket, "/VolumeDriver.Path", json!({"Name":"data"})).await,
            json!({"Mountpoint":"/var/lib/ployz-volumes/data","Err":""})
        );
        assert_eq!(
            post(
                &socket,
                "/VolumeDriver.Unmount",
                json!({"Name":"data","ID":"container"}),
            )
            .await,
            json!({"Err":""})
        );
        server.abort();
    }

    async fn post(socket: &Path, route: &str, body: Value) -> Value {
        let mut stream = send(socket, route, &serde_json::to_vec(&body).unwrap()).await;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let body = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .and_then(|index| response.get(index + 4..))
            .unwrap();
        serde_json::from_slice(body).unwrap()
    }

    /// Asserts the plugin closes the connection without writing any response bytes.
    async fn assert_hangs_up(socket: &Path, route: &str, body: &[u8]) {
        let mut stream = send(socket, route, body).await;
        let mut response = Vec::new();
        // A reset is also a hang-up; only bytes written before it matter.
        let _ = stream.read_to_end(&mut response).await;
        assert!(
            response.is_empty(),
            "{route} answered {}",
            String::from_utf8_lossy(&response)
        );
    }

    async fn send(socket: &Path, route: &str, body: &[u8]) -> UnixStream {
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(
                format!(
                    "POST {route} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        stream.write_all(body).await.unwrap();
        stream
    }

    fn error(response: &Value) -> &str {
        response.get("Err").and_then(Value::as_str).unwrap()
    }
}
