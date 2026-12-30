//! What each running Service container uses, every 10 s, read from its cgroup and its
//! network namespace. Asking Docker costs dockerd and containerd milliseconds a container,
//! and listing containers more than their stats, so Docker is asked about a container only
//! once an event says it changed. It answers each time only for one whose files this Machine
//! cannot read, such as one under cgroup v1.
//!
//! The series are the ones the Collector's `docker_stats` receiver sent before, and Cloud
//! reads both alike: each number is the one Docker reports.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read as _,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::MetadataExt as _,
    },
    path::PathBuf,
    pin::pin,
    time::Duration,
};

use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{ContainerInspectResponse, ContainerStatsResponse},
    query_parameters::{EventsOptionsBuilder, ListContainersOptionsBuilder},
};
use futures_util::{Stream, StreamExt as _, stream};
use ployz_core::{ContainerId, labels};
use rustix::fs::{Mode, OFlags};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::timeout};

use super::emit::{attribute, point};
use crate::docker::live_stats::{in_use, sample};

const EVENTS_RETRY: Duration = Duration::from_secs(5);
const DOCKER_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const DOCKER_TIMEOUT: Duration = Duration::from_secs(2);
/// Leaves the rest of the 10 s for the other readings.
const DOCKER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const DOCKER_CALLS: usize = 8;

/// One run of a container, from its start to its exit.
#[derive(Clone)]
struct Running {
    attributes: Vec<Value>,
    start_nanos: i64,
    source: Source,
}

#[derive(Clone, Copy)]
enum Source {
    /// The files of the container's first process, at this PID.
    Kernel(u32),
    Docker,
}

#[derive(Debug, PartialEq, Eq)]
struct Usage {
    cpu_nanos: u64,
    memory: u64,
    memory_limit: u64,
    networks: Vec<Network>,
    blocks: Vec<BlockIo>,
}

#[derive(Debug, PartialEq, Eq)]
struct Network {
    interface: String,
    rx_bytes: u64,
    tx_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct BlockIo {
    major: u64,
    minor: u64,
    operation: &'static str,
    bytes: u64,
}

pub(super) struct Reading {
    container: Running,
    usage: Usage,
}

/// What Docker's events leave to ask about.
enum Change {
    /// The event stream only just opened, so any container may have changed.
    Any,
    One(ContainerId),
}

/// The Service containers Docker last said it runs. While it does not answer, they stand, and
/// each one still running is still read.
pub(super) struct Containers {
    docker: Docker,
    changes: mpsc::UnboundedReceiver<Change>,
    relist: bool,
    changed: HashSet<ContainerId>,
    running: HashMap<ContainerId, Running>,
}

impl Containers {
    pub(super) fn follow(docker: Docker) -> Self {
        let (changed, changes) = mpsc::unbounded_channel();
        tokio::spawn(follow_events(docker.clone(), changed));
        Self {
            docker,
            changes,
            relist: false,
            changed: HashSet::new(),
            running: HashMap::new(),
        }
    }

    /// Reads each running container once. One that exited meanwhile has no reading.
    pub(super) async fn read(&mut self) -> Vec<Reading> {
        self.refresh().await;
        let mut readings = self.ask_docker().await;
        let running = self.running.clone();
        let read = tokio::task::spawn_blocking(move || Kernel::default().read_all(running)).await;
        readings.extend(read.unwrap_or_default());
        readings
    }

    /// Asks Docker about each changed container. One it does not answer for in time is asked
    /// about again at the next reading.
    async fn refresh(&mut self) {
        while let Ok(change) = self.changes.try_recv() {
            match change {
                Change::Any => self.relist = true,
                Change::One(id) => {
                    self.changed.insert(id);
                }
            }
        }
        if self.relist
            && let Some(listed) = list(&self.docker).await
        {
            self.relist = false;
            self.running.retain(|id, _| listed.contains(id));
            self.changed.extend(listed);
        }
        let docker = &self.docker;
        let inspected = stream::iter(self.changed.clone())
            .map(|id| async move { (id, inspect(docker, &id).await) })
            .buffer_unordered(DOCKER_CALLS);
        for (id, inspected) in within(DOCKER_TIMEOUT, inspected).await {
            let Ok(running) = inspected else { continue };
            self.changed.remove(&id);
            match running {
                Some(running) => self.running.insert(id, running),
                None => self.running.remove(&id),
            };
        }
    }

    async fn ask_docker(&self) -> Vec<Reading> {
        let asked = self
            .running
            .iter()
            .filter(|(_, container)| matches!(container.source, Source::Docker))
            .map(|(id, container)| (*id, container.clone()))
            .collect::<Vec<_>>();
        let docker = &self.docker;
        let answers = stream::iter(asked)
            .map(|(id, container)| async move {
                Some(Reading {
                    usage: reported(&sample(docker, &id).await?)?,
                    container,
                })
            })
            .buffer_unordered(DOCKER_CALLS);
        within(DOCKER_READ_TIMEOUT, answers)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
}

/// Sends every change until the reader is dropped, reopening the stream when Docker ends it.
async fn follow_events(docker: Docker, changed: mpsc::UnboundedSender<Change>) {
    let filters = HashMap::from([
        ("type", vec!["container"]),
        ("label", vec![labels::NAMESPACE]),
        ("event", vec!["start", "die", "pause", "unpause", "rename"]),
    ]);
    loop {
        let before_the_stream = chrono::Utc::now().timestamp().to_string();
        let options = EventsOptionsBuilder::default()
            .filters(&filters)
            .since(&before_the_stream)
            .build();
        if changed.send(Change::Any).is_err() {
            return;
        }
        let mut events = pin!(docker.events(Some(options)));
        while let Some(Ok(event)) = events.next().await {
            let id = event.actor.and_then(|actor| actor.id);
            if let Some(id) = id.and_then(|id| ContainerId::parse(id).ok())
                && changed.send(Change::One(id)).is_err()
            {
                return;
            }
        }
        tokio::time::sleep(EVENTS_RETRY).await;
    }
}

/// What `answers` yields before `limit` is up.
async fn within<T>(limit: Duration, answers: impl Stream<Item = T>) -> Vec<T> {
    answers
        .take_until(tokio::time::sleep(limit))
        .collect()
        .await
}

/// One OTLP resource for each reading, all taken at `at`, which is how Cloud counts scrapes.
pub(super) fn resource_metrics(at: i64, readings: &[Reading]) -> Vec<Value> {
    readings
        .iter()
        .map(|reading| {
            json!({
                "resource": { "attributes": reading.container.attributes },
                "scopeMetrics": [{ "scope": { "name": "ployzd" }, "metrics": metrics(at, reading) }],
            })
        })
        .collect()
}

fn metrics(at: i64, Reading { container, usage }: &Reading) -> Vec<Value> {
    let point = |attributes, value| point(at, attributes, Some(container.start_nanos), value);
    let sum = |name: &str, unit: &str, monotonic: bool, points: Vec<Value>| {
        let sum = json!({
            "aggregationTemporality": 2,
            "isMonotonic": monotonic,
            "dataPoints": points,
        });
        (!points.is_empty()).then(|| json!({ "name": name, "unit": unit, "sum": sum }))
    };
    let counter = |name, unit, points| sum(name, unit, true, points);
    let gauge = |name, value| sum(name, "By", false, vec![point(vec![], value)]);
    let traffic = |bytes: fn(&Network) -> u64| {
        let point = |network: &Network| {
            let interface = vec![attribute("interface", &network.interface)];
            point(interface, bytes(network))
        };
        usage.networks.iter().map(point).collect()
    };
    let blocks = usage.blocks.iter().map(|block| {
        let device = vec![
            attribute("device_major", &block.major.to_string()),
            attribute("device_minor", &block.minor.to_string()),
            attribute("operation", block.operation),
        ];
        point(device, block.bytes)
    });
    let cpu = vec![point(vec![], usage.cpu_nanos)];
    let (rx, tx) = (
        traffic(|network| network.rx_bytes),
        traffic(|network| network.tx_bytes),
    );
    [
        counter("container.cpu.usage.total", "ns", cpu),
        gauge("container.memory.usage.total", usage.memory),
        gauge("container.memory.usage.limit", usage.memory_limit),
        counter("container.network.io.usage.rx_bytes", "By", rx),
        counter("container.network.io.usage.tx_bytes", "By", tx),
        counter(
            "container.blockio.io_service_bytes_recursive",
            "By",
            blocks.collect(),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Docker did not say whether the container runs.
struct Unanswered;

async fn inspect(docker: &Docker, id: &ContainerId) -> Result<Option<Running>, Unanswered> {
    match docker.inspect_container(id.as_str(), None).await {
        Ok(inspected) => Ok(Running::of(id, inspected, &Kernel::default())),
        Err(DockerError::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(None),
        Err(_) => Err(Unanswered),
    }
}

impl Running {
    /// `None` for a container that does not run, and for one no Service's charts show: a hook,
    /// or one outside Ployz.
    fn of(id: &ContainerId, inspected: ContainerInspectResponse, kernel: &Kernel) -> Option<Self> {
        let labelled = inspected.config?.labels?;
        if labelled.contains_key(labels::HOOK) || labelled.get(labels::NAMESPACE)?.is_empty() {
            return None;
        }
        let state = inspected.state?;
        let pid = u32::try_from(state.pid?).ok().filter(|pid| *pid > 0)?;
        if state.paused == Some(true) {
            return None;
        }
        let mut attributes = vec![
            attribute("container.id", id.as_str()),
            attribute("container.name", inspected.name?.trim_start_matches('/')),
        ];
        attributes.extend(
            [labels::NAMESPACE, labels::SERVICE_NAME, labels::SERVICE_ID]
                .into_iter()
                .filter_map(|label| Some((label, labelled.get(label)?)))
                .filter(|(_, value)| !value.is_empty())
                .map(|(label, value)| attribute(label, value)),
        );
        Some(Self {
            attributes,
            start_nanos: chrono::DateTime::parse_from_rfc3339(&state.started_at?)
                .ok()?
                .timestamp_nanos_opt()?,
            source: if kernel.read(id, pid, u64::MAX).is_some() {
                Source::Kernel(pid)
            } else {
                Source::Docker
            },
        })
    }
}

async fn list(docker: &Docker) -> Option<HashSet<ContainerId>> {
    let filters = HashMap::from([
        ("label", vec![labels::NAMESPACE]),
        ("status", vec!["running"]),
    ]);
    let options = ListContainersOptionsBuilder::default()
        .filters(&filters)
        .build();
    match timeout(DOCKER_LIST_TIMEOUT, docker.list_containers(Some(options))).await {
        Ok(Ok(listed)) => Some(
            listed
                .into_iter()
                .filter_map(|container| ContainerId::parse(container.id?).ok())
                .collect(),
        ),
        Ok(Err(error)) => {
            tracing::warn!(%error, "cannot list the containers to measure");
            None
        }
        Err(_) => {
            tracing::warn!("Docker did not list the containers to measure in time");
            None
        }
    }
}

/// Where the kernel reports what processes use.
struct Kernel {
    proc: PathBuf,
    cgroups: PathBuf,
}

impl Default for Kernel {
    fn default() -> Self {
        Self {
            proc: "/proc".into(),
            cgroups: "/sys/fs/cgroup".into(),
        }
    }
}

impl Kernel {
    fn read_all(&self, running: HashMap<ContainerId, Running>) -> Vec<Reading> {
        let machine_memory = fs::read_to_string(self.proc.join("meminfo"))
            .ok()
            .and_then(|meminfo| field(&meminfo, "MemTotal:"))
            .map_or(u64::MAX, |kib| kib * 1024);
        running
            .into_iter()
            .filter_map(|(id, container)| {
                let Source::Kernel(pid) = container.source else {
                    return None;
                };
                Some(Reading {
                    usage: self.read(&id, pid, machine_memory)?,
                    container,
                })
            })
            .collect()
    }

    /// The process at `pid` and its cgroup, while it runs in the container `id`. A descriptor of
    /// `/proc/<pid>` stays with its process, so a process the kernel gives the PID to later is
    /// never read through it.
    fn process(&self, id: &ContainerId, pid: u32) -> Option<(File, PathBuf)> {
        let process = File::open(self.proc.join(pid.to_string())).ok()?;
        let cgroup = container_cgroup(&read_at(&process, "cgroup")?, id)?;
        Some((process, self.cgroups.join(cgroup)))
    }

    /// `None` where any of it is missing: a part never reads as zero.
    fn read(&self, id: &ContainerId, pid: u32, machine_memory: u64) -> Option<Usage> {
        let (process, cgroup) = self.process(id, pid)?;
        let file = |name: &str| fs::read_to_string(cgroup.join(name)).ok();
        let memory = file("memory.current")?.trim().parse::<u64>().ok()?;
        let inactive = field(&file("memory.stat")?, "inactive_file")?;
        let limit = match file("memory.max")?.trim() {
            "max" => machine_memory,
            limit => limit.parse::<u64>().ok()?.min(machine_memory),
        };
        Some(Usage {
            cpu_nanos: field(&file("cpu.stat")?, "usage_usec")? * 1000,
            memory: if inactive < memory {
                memory - inactive
            } else {
                memory
            },
            memory_limit: limit,
            networks: if self.on_machine_network(&process)? {
                Vec::new()
            } else {
                networks(&read_at(&process, "net/dev")?)
            },
            blocks: file("io.stat").map_or_else(no_io_controller, |stat| blocks(&stat)),
        })
    }

    /// Docker counts no traffic for a container on the Machine's own network.
    fn on_machine_network(&self, process: &File) -> Option<bool> {
        let own = fs::metadata(self.proc.join("self/ns/net")).ok()?;
        let of_container = File::from(open_at(process, "ns/net")?).metadata().ok()?;
        Some((own.dev(), own.ino()) == (of_container.dev(), of_container.ino()))
    }
}

fn open_at(dir: impl AsFd, path: &str) -> Option<OwnedFd> {
    rustix::fs::openat(dir, path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).ok()
}

fn read_at(dir: &File, path: &str) -> Option<String> {
    let mut text = String::new();
    File::from(open_at(dir, path)?)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// The container's cgroup below the root of cgroup v2, from `/proc/<pid>/cgroup`. Every cgroup
/// driver puts the container's ID in its cgroup's name. Its first process may sit further
/// down, as systemd does in a container.
fn container_cgroup(text: &str, id: &ContainerId) -> Option<PathBuf> {
    let path = text.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let end = path.find(id.as_str())? + id.as_str().len();
    let end = path
        .get(end..)?
        .find('/')
        .map_or(path.len(), |rest| end + rest);
    path.get(..end).map(PathBuf::from)
}

/// The number after `key` in a file of `key value` lines.
fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut words = line.split_ascii_whitespace();
        (words.next()? == key).then(|| words.next()?.parse().ok())?
    })
}

/// The interfaces Docker made in a container, which it names `eth0`, `eth1` and so on. It
/// counts no other, such as a tunnel the container opened.
fn networks(net_dev: &str) -> Vec<Network> {
    net_dev
        .lines()
        .filter_map(|line| {
            let (interface, counters) = line.split_once(':')?;
            let interface = interface.trim();
            let index = interface.strip_prefix("eth")?;
            if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let mut counters = counters.split_ascii_whitespace();
            Some(Network {
                interface: interface.to_owned(),
                rx_bytes: counters.next()?.parse().ok()?,
                tx_bytes: counters.nth(7)?.parse().ok()?,
            })
        })
        .collect()
}

/// Without the io controller `io.stat` is absent, and Docker reports no block IO.
fn no_io_controller() -> Vec<BlockIo> {
    Vec::new()
}

/// Reads and writes by device, from lines like `8:0 rbytes=1 wbytes=2 rios=3`.
fn blocks(io_stat: &str) -> Vec<BlockIo> {
    io_stat
        .lines()
        .filter_map(|line| {
            let (device, counters) = line.split_once(' ')?;
            let (major, minor) = device.split_once(':')?;
            let (major, minor) = (major.parse().ok()?, minor.parse().ok()?);
            let bytes = |key: &str| {
                counters
                    .split_ascii_whitespace()
                    .find_map(|counter| counter.strip_prefix(key)?.parse().ok())
                    .unwrap_or(0)
            };
            Some(
                [("read", bytes("rbytes=")), ("write", bytes("wbytes="))].map(
                    |(operation, bytes)| BlockIo {
                        major,
                        minor,
                        operation,
                        bytes,
                    },
                ),
            )
        })
        .flatten()
        .collect()
}

/// The same reading from Docker's own stats. cgroup v1 spells operations `Read` and `Write`.
fn reported(stats: &ContainerStatsResponse) -> Option<Usage> {
    let memory = stats.memory_stats.as_ref()?;
    let entries = stats
        .blkio_stats
        .as_ref()
        .and_then(|blkio| blkio.io_service_bytes_recursive.as_deref())
        .unwrap_or_default();
    Some(Usage {
        cpu_nanos: stats.cpu_stats.as_ref()?.cpu_usage.as_ref()?.total_usage?,
        memory: in_use(memory)?,
        memory_limit: memory.limit?,
        networks: stats
            .networks
            .iter()
            .flatten()
            .filter_map(|(interface, network)| {
                Some(Network {
                    interface: interface.clone(),
                    rx_bytes: network.rx_bytes?,
                    tx_bytes: network.tx_bytes?,
                })
            })
            .collect(),
        blocks: entries
            .iter()
            .filter_map(|entry| {
                let op = entry.op.as_deref()?;
                Some(BlockIo {
                    major: entry.major?,
                    minor: entry.minor?,
                    operation: ["read", "write"]
                        .into_iter()
                        .find(|operation| op.eq_ignore_ascii_case(operation))?,
                    bytes: entry.value?,
                })
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, fs, os::unix::fs::symlink};

    use bollard::models::{ContainerConfig, ContainerInspectResponse, ContainerState};
    use ployz_core::ContainerId;
    use serde_json::json;

    use super::{BlockIo, Kernel, Network, Reading, Running, Usage, resource_metrics};
    use crate::test_dir::TestDir;

    const ID: &str = "4f1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c";
    const PID: u32 = 4321;
    const MACHINE_MEMORY: u64 = 4_000_000_000;
    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:     900       9    0    0    0     0          0         0      900       9    0    0    0     0       0          0
  eth0:    1500      12    1    2    0     0          0         0     2600      14    0    3    0     0       0          0
  tun0:     700       7    0    0    0     0          0         0      800       8    0    0    0     0       0          0
  eth1:55000000     120    0    0    0     0          0         0       44       1    0    0    0     0       0          0
";

    /// A Machine whose process [`PID`] runs in the cgroup `cgroup`, named by `line` in its
    /// `/proc` entry.
    fn machine(line: &str, cgroup: &str) -> (TestDir, Kernel) {
        let root = TestDir::new("container-usage");
        let kernel = Kernel {
            proc: root.0.join("proc"),
            cgroups: root.0.join("cgroup"),
        };
        for (process, namespace) in [("self", "machine-net"), ("4321", "container-net")] {
            let process = kernel.proc.join(process);
            fs::create_dir_all(process.join("ns")).unwrap();
            fs::create_dir_all(process.join("net")).unwrap();
            fs::write(root.0.join(namespace), "").unwrap();
            symlink(root.0.join(namespace), process.join("ns/net")).unwrap();
        }
        let process = kernel.proc.join("4321");
        fs::write(process.join("cgroup"), line).unwrap();
        fs::write(process.join("net/dev"), NET_DEV).unwrap();
        let cgroup = kernel.cgroups.join(cgroup);
        fs::create_dir_all(&cgroup).unwrap();
        for (file, text) in [
            (
                "cpu.stat",
                "usage_usec 7012345\nuser_usec 5000000\nsystem_usec 2012345\n",
            ),
            ("memory.current", "9000000\n"),
            (
                "memory.stat",
                "anon 5000000\nfile 4000000\ninactive_file 1000000\nactive_file 3000000\n",
            ),
            ("memory.max", "max\n"),
            (
                "io.stat",
                "8:0 rbytes=4096 wbytes=8192 rios=1 wios=2 dbytes=0 dios=0\n7:1 \n253:0 rbytes=1 wbytes=2 rios=1 wios=1 dbytes=0 dios=0\n",
            ),
        ] {
            fs::write(cgroup.join(file), text).unwrap();
        }
        (root, kernel)
    }

    fn id() -> ContainerId {
        ContainerId::parse(ID).unwrap()
    }

    fn usage() -> Usage {
        let block = |major, minor, operation, bytes| BlockIo {
            major,
            minor,
            operation,
            bytes,
        };
        let network = |interface: &str, rx_bytes, tx_bytes| Network {
            interface: interface.to_owned(),
            rx_bytes,
            tx_bytes,
        };
        Usage {
            cpu_nanos: 7_012_345_000,
            memory: 8_000_000,
            memory_limit: MACHINE_MEMORY,
            networks: vec![network("eth0", 1500, 2600), network("eth1", 55_000_000, 44)],
            blocks: vec![
                block(8, 0, "read", 4096),
                block(8, 0, "write", 8192),
                block(7, 1, "read", 0),
                block(7, 1, "write", 0),
                block(253, 0, "read", 1),
                block(253, 0, "write", 2),
            ],
        }
    }

    #[test]
    fn a_container_is_read_from_its_own_cgroup_under_every_driver() {
        for (path, cgroup) in [
            (
                format!("system.slice/docker-{ID}.scope"),
                format!("system.slice/docker-{ID}.scope"),
            ),
            (format!("docker/{ID}"), format!("docker/{ID}")),
            (format!("docker/{ID}/init.scope"), format!("docker/{ID}")),
        ] {
            let (_root, kernel) = machine(&format!("0::/{path}\n"), &cgroup);
            assert_eq!(
                kernel.read(&id(), PID, MACHINE_MEMORY),
                Some(usage()),
                "{path}"
            );
        }
    }

    #[test]
    fn a_process_that_took_a_dead_containers_pid_is_not_read_as_it() {
        let other = format!("docker/{}", ID.replace('4', "5"));
        let (_root, kernel) = machine(&format!("0::/{other}\n"), &other);
        assert_eq!(kernel.read(&id(), PID, MACHINE_MEMORY), None);
    }

    /// `None` sends the container to Docker, where a zero would be charted.
    #[test]
    fn what_the_kernel_does_not_report_is_never_zero() {
        let path = format!("docker/{ID}");
        let v1 = format!("4:memory:/{path}\n2:cpu,cpuacct:/{path}\n0::/system.slice/x.service\n");
        let (_root, kernel) = machine(&v1, &path);
        assert_eq!(kernel.read(&id(), PID, MACHINE_MEMORY), None, "cgroup v1");
        for file in ["memory.current", "memory.stat", "memory.max", "cpu.stat"] {
            let (_root, kernel) = machine(&format!("0::/{path}\n"), &path);
            fs::remove_file(kernel.cgroups.join(&path).join(file)).unwrap();
            assert_eq!(kernel.read(&id(), PID, MACHINE_MEMORY), None, "no {file}");
        }
    }

    #[test]
    fn a_container_on_the_machines_network_has_no_traffic_of_its_own() {
        let path = format!("docker/{ID}");
        let (root, kernel) = machine(&format!("0::/{path}\n"), &path);
        let namespace = kernel.proc.join("4321/ns/net");
        fs::remove_file(&namespace).unwrap();
        symlink(root.0.join("machine-net"), namespace).unwrap();
        fs::write(kernel.cgroups.join(&path).join("memory.max"), "268435456\n").unwrap();
        assert_eq!(
            kernel.read(&id(), PID, MACHINE_MEMORY),
            Some(Usage {
                networks: Vec::new(),
                memory_limit: 268_435_456,
                ..usage()
            })
        );
    }

    fn running(labels: &[(&str, &str)]) -> Option<Running> {
        let inspected = ContainerInspectResponse {
            name: Some("/web-1".to_owned()),
            state: Some(ContainerState {
                pid: Some(i64::from(PID)),
                started_at: Some("1970-01-01T00:00:00.000000005Z".to_owned()),
                ..ContainerState::default()
            }),
            config: Some(ContainerConfig {
                labels: Some(
                    labels
                        .iter()
                        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                        .collect::<HashMap<_, _>>(),
                ),
                ..ContainerConfig::default()
            }),
            ..ContainerInspectResponse::default()
        };
        let path = format!("docker/{ID}");
        let (_root, kernel) = machine(&format!("0::/{path}\n"), &path);
        Running::of(&id(), inspected, &kernel)
    }

    const SERVICE: [(&str, &str); 3] = [
        ("ployz.namespace", "app--production"),
        ("ployz.service.name", "web"),
        ("ployz.service.id", "s1"),
    ];

    #[test]
    fn hooks_and_containers_outside_ployz_are_not_measured() {
        assert!(running(&SERVICE).is_some());
        assert!(running(&[("com.example.app", "x")]).is_none());
        let hook = [&SERVICE[..], &[("ployz.service.hook", "pre-deploy")]].concat();
        assert!(running(&hook).is_none());
    }

    /// Cloud selects these rows by metric name and attribute, and a counter by its flag.
    #[test]
    fn a_reading_is_sent_as_the_series_cloud_reads() {
        let reading = Reading {
            container: running(&SERVICE).unwrap(),
            usage: Usage {
                cpu_nanos: 1,
                memory: 2,
                memory_limit: 3,
                networks: vec![Network {
                    interface: "eth0".to_owned(),
                    rx_bytes: 4,
                    tx_bytes: 5,
                }],
                blocks: vec![BlockIo {
                    major: 8,
                    minor: 0,
                    operation: "read",
                    bytes: 6,
                }],
            },
        };
        let text =
            |key: &str, value: &str| json!({ "key": key, "value": { "stringValue": value } });
        let sum = |name: &str,
                   unit: &str,
                   monotonic: bool,
                   attributes: serde_json::Value,
                   value: &str| {
            json!({ "name": name, "unit": unit, "sum": {
                "aggregationTemporality": 2,
                "isMonotonic": monotonic,
                "dataPoints": [{
                    "attributes": attributes,
                    "timeUnixNano": "9",
                    "startTimeUnixNano": "5",
                    "asInt": value,
                }],
            }})
        };
        let interface = json!([text("interface", "eth0")]);
        let device = json!([
            text("device_major", "8"),
            text("device_minor", "0"),
            text("operation", "read"),
        ]);
        assert_eq!(
            resource_metrics(9, &[reading]),
            [json!({
                "resource": { "attributes": [
                    text("container.id", ID),
                    text("container.name", "web-1"),
                    text("ployz.namespace", "app--production"),
                    text("ployz.service.name", "web"),
                    text("ployz.service.id", "s1"),
                ]},
                "scopeMetrics": [{ "scope": { "name": "ployzd" }, "metrics": [
                    sum("container.cpu.usage.total", "ns", true, json!([]), "1"),
                    sum("container.memory.usage.total", "By", false, json!([]), "2"),
                    sum("container.memory.usage.limit", "By", false, json!([]), "3"),
                    sum("container.network.io.usage.rx_bytes", "By", true, interface.clone(), "4"),
                    sum("container.network.io.usage.tx_bytes", "By", true, interface, "5"),
                    sum("container.blockio.io_service_bytes_recursive", "By", true, device, "6"),
                ]}],
            })]
        );
    }
}
