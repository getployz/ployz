//! Test support: Docker-in-Docker Clusters for the ignored informing suite, and in-process
//! fakes of the Machine API, an ACME directory, a release key and a fleet.

pub mod fake_acme;
pub mod fake_fleet;
pub mod fake_machine;
mod machine_admin;
mod poll;
pub mod release_key;
pub mod rotation;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io::{self, Read as _},
    net::{Ipv4Addr, TcpListener},
    process::{Command, Output},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use ployz_core::{
    AdvertisedEndpoint, CORROSION_API_PORT, CORROSION_GOSSIP_PORT, ContainerId,
    DescribeContractRequest, DeviceKey, DockerVolumeName, EnrollAs, EnrollRequest, Enrolled,
    InspectRequest, JoinPin, LeaveRequest, Left, ListImagesRequest, LocalMachinePhase,
    MACHINE_API_PORT, Machine, MachineName, MachineRpcClient, MembershipObservation, OpaquePayload,
    Registered, RpcResponse, RpcResponseBody,
    authority::{Signer, join::JoinConfirmation},
    op, shell,
};
use thiserror::Error;

pub use machine_admin::Admission;
pub use poll::{Attempt, WaitError, hold_for, poll_until};

pub const SERVICE_CONTAINER_IMAGE: &str = "alpine:3.23.3";
pub(crate) const OWNER_LABEL: &str = "dev.ployz.testkit";
pub(crate) const CLUSTER_LABEL: &str = "dev.ployz.testkit.cluster";
const HOST_ENTRY_API_PORT: u16 = 51003;
const CLUSTER_NETWORK: &str = "10.210.0.0/16";
static RESERVED_PORTS: LazyLock<Mutex<BTreeSet<u16>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

/// Per-Machine knobs that are not derived from the Cluster name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachinePlan {
    pub api_port: u16,
    pub environment: BTreeMap<String, String>,
    pub daemon_args: Vec<String>,
}

/// Planned Docker-in-Docker Cluster.
///
/// Network name, labels, Machine container names, and privileged are derived
/// from the Cluster name. [`Cluster`] is the running Cluster and tears it down
/// on [`Drop`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClusterPlan {
    name: String,
    pub machines: Vec<MachinePlan>,
}

impl ClusterPlan {
    /// Plan a Cluster whose Docker identity is derived from `name`.
    ///
    /// # Errors
    ///
    /// Returns [`TestkitError::InvalidClusterName`] when `name` is empty or
    /// contains a byte that is not ASCII alphanumeric or `-`.
    /// Returns [`TestkitError::PortAllocation`] when a Machine API port cannot
    /// be reserved.
    pub fn new(name: &str, machine_count: usize) -> Result<Self, TestkitError> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(TestkitError::InvalidClusterName(name.to_owned()));
        }
        let machines = (0..machine_count)
            .map(|_| {
                Ok(MachinePlan {
                    api_port: reserve_loopback_port()?,
                    environment: BTreeMap::from([
                        ("PLOYZ_ACME_DIRECTORY".to_owned(), String::new()),
                        ("PLOYZ_INGRESS_DEBUG".to_owned(), "1".to_owned()),
                    ]),
                    daemon_args: Vec::new(),
                })
            })
            .collect::<Result<_, io::Error>>()
            .map_err(TestkitError::PortAllocation)?;
        Ok(Self {
            name: name.to_owned(),
            machines,
        })
    }

    /// Cluster name the rest of the Docker identity is derived from.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Docker network name: `ployz-testkit-{name}`.
    #[must_use]
    pub fn network(&self) -> String {
        format!("ployz-testkit-{}", self.name)
    }

    /// Owner and Cluster labels derived from the Cluster name.
    #[must_use]
    pub fn labels(&self) -> BTreeMap<String, String> {
        labels(&self.name)
    }

    /// Docker container name for the Machine at `index`: `ployz-testkit-{name}-{index}`.
    #[must_use]
    pub fn machine_name(&self, index: usize) -> String {
        format!("ployz-testkit-{}-{index}", self.name)
    }

    #[must_use]
    pub fn teardown_filters(&self) -> [String; 2] {
        [
            format!("label={OWNER_LABEL}=true"),
            format!("label={CLUSTER_LABEL}={}", self.name),
        ]
    }
}

/// The Enroll a joiner takes `registration` with, pinned to `device` as `ployz server add`
/// pins the person's own Device: the joiner takes only an approval that Device signed.
#[must_use]
pub fn join_request(
    first: &Machine,
    registration: &Registered,
    device: DeviceKey,
) -> EnrollRequest {
    let mut visible_peers = registration.visible_peers.clone();
    if !visible_peers.iter().any(|machine| machine.id == first.id) {
        visible_peers.push(first.clone());
    }
    EnrollRequest {
        role: EnrollAs::Member {
            pin: Some(JoinPin {
                devices: vec![device],
            }),
            registration: Registered {
                visible_peers,
                ..registration.clone()
            },
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    }
}

fn labels(cluster: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (OWNER_LABEL.to_owned(), "true".to_owned()),
        (CLUSTER_LABEL.to_owned(), cluster.to_owned()),
    ])
}

fn reserve_loopback_port() -> io::Result<u16> {
    loop {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        if RESERVED_PORTS
            .lock()
            .map_err(|_| io::Error::other("testkit port reservation lock poisoned"))?
            .insert(port)
        {
            return Ok(port);
        }
    }
}

pub struct Cluster {
    plan: ClusterPlan,
    /// The Device that approves every join, as a person's own computer does.
    device: Signer,
}

impl Cluster {
    pub fn create(plan: ClusterPlan) -> Result<Self, TestkitError> {
        let image = std::env::var("PLOYZ_TESTKIT_IMAGE").map_err(|_| TestkitError::ImageUnset)?;
        let labels = plan.labels();
        let network = plan.network();
        let mut network_args = vec!["network".to_owned(), "create".to_owned()];
        for (key, value) in &labels {
            network_args.extend(["--label".to_owned(), format!("{key}={value}")]);
        }
        network_args.push(network.clone());
        docker(network_args)?;
        let cluster = Self::planned(plan)?;
        for (index, machine) in cluster.plan.machines.iter().enumerate() {
            let mut args = vec![
                "run".to_owned(),
                "--detach".to_owned(),
                "--privileged".to_owned(),
                "--name".to_owned(),
                cluster.plan.machine_name(index),
                "--network".to_owned(),
                network.clone(),
                "--add-host".to_owned(),
                "host.docker.internal:host-gateway".to_owned(),
            ];
            for (key, value) in &labels {
                args.extend(["--label".to_owned(), format!("{key}={value}")]);
            }
            for (key, value) in &machine.environment {
                args.extend(["--env".to_owned(), format!("{key}={value}")]);
            }
            args.extend([
                "--env".to_owned(),
                format!("PLOYZ_TESTKIT_HOST_API_PORT={HOST_ENTRY_API_PORT}"),
                "--publish".to_owned(),
                format!("127.0.0.1:{}:{HOST_ENTRY_API_PORT}", machine.api_port),
                image.clone(),
            ]);
            args.extend(machine.daemon_args.clone());
            if let Err(error) = docker(args) {
                let _ = cluster.teardown();
                return Err(error);
            }
        }
        Ok(cluster)
    }

    fn planned(plan: ClusterPlan) -> Result<Self, TestkitError> {
        let mut seed = [0; 32];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut random| random.read_exact(&mut seed))
            .map_err(TestkitError::DeviceKey)?;
        Ok(Self {
            plan,
            device: Signer::from_seed(&seed),
        })
    }

    /// The Device this Cluster's joins are approved with.
    #[must_use]
    pub fn device(&self) -> DeviceKey {
        self.device.public().into()
    }

    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), TestkitError> {
        let deadline = Instant::now() + timeout;
        for index in 0..self.plan.machines.len() {
            let request =
                op::DescribeContract::into_request(DescribeContractRequest {}).encode()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            poll_until(remaining, "Machine API answers", async || {
                match self.client(index).await {
                    Ok(mut client) => client.describe_contract(request.clone()).await.is_ok(),
                    Err(_) => false,
                }
            })
            .await
            .map_err(|_| self.readiness_timeout(index))?;
        }
        Ok(())
    }

    pub async fn initialize_two(&self) -> Result<[Machine; 2], TestkitError> {
        if self.plan.machines.len() != 2 {
            return Err(TestkitError::MachineCount {
                expected: 2,
                actual: self.plan.machines.len(),
            });
        }
        Ok(self
            .initialize_all()
            .await?
            .try_into()
            .expect("checked length"))
    }

    pub async fn initialize_three(&self) -> Result<[Machine; 3], TestkitError> {
        if self.plan.machines.len() != 3 {
            return Err(TestkitError::MachineCount {
                expected: 3,
                actual: self.plan.machines.len(),
            });
        }
        Ok(self
            .initialize_all()
            .await?
            .try_into()
            .expect("checked length"))
    }

    /// Initialize Machine 0 and wait out the daemon restart that follows:
    /// returns once the Machine participates and its store lists it.
    ///
    /// # Errors
    ///
    /// Returns if initialization fails, the Machine never participates, or
    /// its record changed across the restart.
    pub async fn initialize_entry(&self) -> Result<Machine, TestkitError> {
        self.wait_ready(Duration::from_secs(30)).await?;
        let initialized = self.initialize_first().await?;
        let first = self
            .wait_phase(0, LocalMachinePhase::Participating, Duration::from_secs(60))
            .await?
            .machine
            .ok_or_else(|| TestkitError::Rpc("initialized Machine record is missing".into()))?;
        if first != initialized {
            return Err(TestkitError::Rpc(
                "initialized Machine changed across restart".into(),
            ));
        }
        self.wait_machine_count(0, 1, Duration::from_secs(60))
            .await?;
        Ok(first)
    }

    async fn initialize_all(&self) -> Result<Vec<Machine>, TestkitError> {
        let first = self.initialize_entry().await?;
        let mut machines = vec![first];
        for index in 1..self.plan.machines.len() {
            machines.push(
                self.add_machine(0, index, &format!("machine-{}", index + 1))
                    .await?,
            );
            for entry in 0..=index {
                self.wait_machine_count(entry, index + 1, Duration::from_secs(60))
                    .await?;
            }
        }
        Ok(machines)
    }

    /// Initialize two Machines and prove a joining Machine does not serve
    /// store-dependent data below its frontier.
    ///
    /// # Errors
    ///
    /// Returns if the Cluster is not two Machines, a join RPC fails, or the
    /// frontier barrier is violated.
    pub async fn initialize_two_with_join_barrier(&self) -> Result<[Machine; 2], TestkitError> {
        if self.plan.machines.len() != 2 {
            return Err(TestkitError::MachineCount {
                expected: 2,
                actual: self.plan.machines.len(),
            });
        }
        let first = self.initialize_entry().await?;
        self.seed_observation(0)?;
        let admission = self.register_second().await?;
        let registered = admission.registration.clone();
        self.gossip_rule(1, "--insert")?;
        let confirmation = self
            .join(1, join_request(&first, &registered, self.device()))
            .await?;
        self.confirm(&admission, 1, confirmation).await?;
        self.wait_for_join_barrier(1, &registered).await?;
        self.wait_machine_count(0, 2, Duration::from_secs(60))
            .await?;
        self.wait_machine_count(1, 2, Duration::from_secs(60))
            .await?;
        Ok([first, registered.assigned_machine])
    }

    async fn wait_for_join_barrier(
        &self,
        index: usize,
        registered: &Registered,
    ) -> Result<(), TestkitError> {
        self.wait_phase(index, LocalMachinePhase::Joining, Duration::from_secs(60))
            .await?;
        if self.inspect(index).await.is_ok_and(|details| {
            version_reached(&details.store_version, &registered.target_versions)
        }) {
            return Err(TestkitError::Rpc(
                "joining Machine reached its frontier while gossip was blocked".into(),
            ));
        }
        if self.machines(index).await.is_ok() {
            return Err(TestkitError::Rpc(
                "joining Machine served store-dependent data below its frontier".into(),
            ));
        }
        self.insert_known_gap(
            index,
            registered.target_versions.keys().next().ok_or_else(|| {
                TestkitError::Rpc("registration returned an empty join frontier".into())
            })?,
        )?;
        self.gossip_rule(index, "--delete")?;
        self.wait_store_version(index, &registered.target_versions, Duration::from_secs(120))
            .await?;
        if self.machines(index).await.is_ok() {
            return Err(TestkitError::Rpc(
                "joining Machine served store-dependent data while a known gap remained".into(),
            ));
        }
        self.clear_known_gaps(index)?;
        self.wait_phase(
            index,
            LocalMachinePhase::Participating,
            Duration::from_secs(120),
        )
        .await?;
        self.read_seeded_observation(index)
    }

    /// Initialize the first Machine.
    ///
    /// # Errors
    ///
    /// Returns when the Machine RPC is unavailable or rejects initialization.
    pub async fn initialize_first(&self) -> Result<Machine, TestkitError> {
        let mut client = self.client(0).await?;
        let (machine, _) = enroll(
            &mut client,
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("machine-1")?,
                    cluster_network: CLUSTER_NETWORK.parse().expect("static network is valid"),
                    public_ip: None,
                    advertised_endpoints: vec![self.endpoint(0)?],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
        )
        .await?;
        Ok(machine)
    }

    /// Enroll Machine `index` with `request`. A joiner admitted under an approval answers
    /// with the confirmation [`Self::confirm`] relays to its admitting Machine.
    pub async fn join(
        &self,
        index: usize,
        request: EnrollRequest,
    ) -> Result<Option<JoinConfirmation>, TestkitError> {
        enroll(&mut self.client(index).await?, request)
            .await
            .map(|(_, confirmation)| confirmation)
    }

    fn seed_observation(&self, index: usize) -> Result<(), TestkitError> {
        self.corrosion_transaction(
            index,
            r#"[{"query":"INSERT INTO cluster (key, value) VALUES ('l3_seed', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value","params":["seeded"]}]"#,
        )
    }

    fn read_seeded_observation(&self, index: usize) -> Result<(), TestkitError> {
        let output = self.corrosion_request(
            index,
            "v1/queries",
            r#"{"query":"SELECT value FROM cluster WHERE key = 'l3_seed'","params":[]}"#,
        )?;
        if String::from_utf8_lossy(&output.stdout).contains("seeded") {
            Ok(())
        } else {
            Err(TestkitError::Rpc(
                "joining Machine did not replicate the seeded observation".into(),
            ))
        }
    }

    fn insert_known_gap(&self, index: usize, actor: &str) -> Result<(), TestkitError> {
        if !actor.len().is_multiple_of(2) {
            return Err(TestkitError::Rpc(
                "invalid actor ID in join frontier".into(),
            ));
        }
        let bytes = actor
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| {
                std::str::from_utf8(pair)
                    .ok()
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                    .map(|byte| byte.to_string())
                    .ok_or_else(|| TestkitError::Rpc("invalid actor ID in join frontier".into()))
            })
            .collect::<Result<Vec<_>, _>>()?
            .join(",");
        self.corrosion_transaction(
            index,
            &format!(
                r#"[{{"query":"INSERT INTO __corro_bookkeeping_gaps (actor_id, start, end) VALUES (?, 1, 1)","params":[[{bytes}]]}}]"#,
            ),
        )
    }

    fn clear_known_gaps(&self, index: usize) -> Result<(), TestkitError> {
        self.corrosion_transaction(
            index,
            r#"[{"query":"DELETE FROM __corro_bookkeeping_gaps","params":[]}]"#,
        )
    }

    fn corrosion_transaction(&self, index: usize, payload: &str) -> Result<(), TestkitError> {
        let output = self.corrosion_request(index, "v1/transactions", payload)?;
        if String::from_utf8_lossy(&output.stdout).contains("\"error\"") {
            Err(TestkitError::Rpc(format!(
                "Corrosion transaction failed: {}",
                String::from_utf8_lossy(&output.stdout).trim()
            )))
        } else {
            Ok(())
        }
    }

    fn corrosion_request(
        &self,
        index: usize,
        path: &str,
        payload: &str,
    ) -> Result<Output, TestkitError> {
        let script = format!(
            "token=$(cat /var/lib/ployz/corrosion/.api-token); curl --fail --silent --show-error --http2-prior-knowledge -H \"Authorization: Bearer $token\" -H 'Content-Type: application/json' --data-binary {} http://127.0.0.1:{CORROSION_API_PORT}/{path}",
            shell::quote(payload)
        );
        let output = docker_output(["exec", &self.container_name(index)?, "sh", "-c", &script])?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(command_error(output))
        }
    }

    fn gossip_rule(&self, index: usize, action: &str) -> Result<(), TestkitError> {
        let gossip_port = CORROSION_GOSSIP_PORT.to_string();
        docker([
            "exec",
            &self.container_name(index)?,
            "ip6tables",
            action,
            "OUTPUT",
            "--protocol",
            "udp",
            "--destination-port",
            &gossip_port,
            "--jump",
            "DROP",
        ])
    }

    pub fn block_gossip(&self, index: usize) -> Result<(), TestkitError> {
        self.gossip_rule(index, "--insert")
    }

    pub fn unblock_gossip(&self, index: usize) -> Result<(), TestkitError> {
        self.gossip_rule(index, "--delete")
    }

    pub fn write_volume_data(
        &self,
        index: usize,
        name: &DockerVolumeName,
        value: &str,
    ) -> Result<(), TestkitError> {
        docker([
            "exec",
            &self.container_name(index)?,
            "sh",
            "-c",
            &format!(
                "printf %s {} > /var/lib/docker/volumes/{}/_data/value",
                shell::quote(value),
                name
            ),
        ])
    }

    pub fn stop(&self, index: usize) -> Result<(), TestkitError> {
        docker(["stop", &self.container_name(index)?])
    }

    pub fn api_socket_address(&self, index: usize) -> Result<std::net::SocketAddr, TestkitError> {
        Ok((Ipv4Addr::LOCALHOST, self.machine(index)?.api_port).into())
    }

    pub fn prepare_bind(&self, index: usize, path: &str, value: &str) -> Result<(), TestkitError> {
        let path = shell::quote(path);
        docker([
            "exec",
            &self.container_name(index)?,
            "sh",
            "-c",
            &format!(
                "mkdir -p {path} && printf %s {} > {path}/value",
                shell::quote(value)
            ),
        ])
    }

    pub fn read_container_file(
        &self,
        index: usize,
        container_id: &ContainerId,
        path: &str,
    ) -> Result<String, TestkitError> {
        let output = docker_output([
            "exec",
            &self.container_name(index)?,
            "docker",
            "exec",
            container_id.as_str(),
            "cat",
            path,
        ])?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(command_error(output))
        }
    }

    pub async fn images(
        &self,
        index: usize,
        reference: Option<String>,
    ) -> Result<ployz_core::MachineImages, TestkitError> {
        let mut client = self.client(index).await?;
        Ok(response(
            client
                .list_images(
                    op::ListImages::into_request(ListImagesRequest {
                        reference,
                        last_tagged: false,
                    })
                    .encode()?,
                )
                .await?
                .into_inner(),
        )?
        .decode::<op::ListImages>()?)
    }

    pub async fn leave(&self, index: usize) -> Result<(), TestkitError> {
        let mut client = self.client(index).await?;
        match response(
            client
                .leave(op::Leave::into_request(LeaveRequest::default()).encode()?)
                .await?
                .into_inner(),
        )?
        .decode::<op::Leave>()?
        {
            Left::Left { .. } => Ok(()),
            Left::Refused { error, .. } => Err(TestkitError::Rpc(error.message)),
        }
    }

    pub fn docker(&self, index: usize, args: &[&str]) -> Result<(), TestkitError> {
        let name = self.container_name(index)?;
        let mut command = vec!["exec", name.as_str(), "docker"];
        command.extend_from_slice(args);
        docker(command)
    }

    pub fn shell(&self, index: usize, script: &str) -> Result<Output, TestkitError> {
        let name = self.container_name(index)?;
        let output = docker_output(["exec", name.as_str(), "sh", "-c", script])?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(command_error(output))
        }
    }

    pub fn container_mounts(
        &self,
        index: usize,
        container_id: &ContainerId,
    ) -> Result<String, TestkitError> {
        let output = docker_output([
            "exec",
            &self.container_name(index)?,
            "docker",
            "inspect",
            "--format",
            "{{json .Mounts}}",
            container_id.as_str(),
        ])?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(command_error(output))
        }
    }

    pub fn remove_container(
        &self,
        index: usize,
        container_id: &ContainerId,
    ) -> Result<(), TestkitError> {
        docker([
            "exec",
            &self.container_name(index)?,
            "docker",
            "rm",
            "--force",
            container_id.as_str(),
        ])
    }

    pub fn logs(&self, index: usize) -> Result<String, TestkitError> {
        let name = self.container_name(index)?;
        let output = docker_output(["logs", name.as_str()])?;
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    }

    pub fn restart(&self, index: usize) -> Result<(), TestkitError> {
        docker(["restart", &self.container_name(index)?])
    }

    pub fn remote_machine_api_rule(
        &self,
        entry_index: usize,
        action: &str,
    ) -> Result<(), TestkitError> {
        docker([
            "exec",
            &self.container_name(entry_index)?,
            "ip6tables",
            action,
            "OUTPUT",
            "--protocol",
            "tcp",
            "--destination-port",
            &MACHINE_API_PORT.to_string(),
            "--jump",
            "REJECT",
        ])
    }

    pub fn api_address(&self, index: usize) -> Result<String, TestkitError> {
        Ok(format!("tcp://127.0.0.1:{}", self.machine(index)?.api_port))
    }

    pub fn machine_shell(&self, index: usize, script: &str) -> Result<String, TestkitError> {
        let output = docker_output(["exec", &self.container_name(index)?, "sh", "-c", script])?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(command_error(output))
        }
    }

    /// The Ingress Proxy configuration the daemon on Machine `index` last wrote.
    pub fn ingress_proxy_config(&self, index: usize) -> Result<String, TestkitError> {
        self.machine_shell(index, "cat /var/lib/ployz/ingress/caddy/caddy.json")
    }

    /// Request each host through Machine `index`'s Ingress Proxy in a loop until `stop_probe`,
    /// logging `<time> probe <host>#<n> <status> <X-Container>` per request. The request
    /// carries `X-Request-Id: <host>#<n>`, so its Caddy log lines can be found.
    pub fn start_probe(&self, index: usize, hosts: &[&str]) -> Result<(), TestkitError> {
        let script = format!(
            "rm -f /tmp/probe.log /tmp/probe.stop /tmp/probe.done; n=0
while [ ! -e /tmp/probe.stop ]; do
  n=$((n+1))
  for h in {}; do
    t=$(date -u +%Y-%m-%dT%H:%M:%S.%NZ)
    r=$(curl -sS -o /dev/null -w '%{{http_code}} %header{{x-container}}' -H \"Host: $h\" -H \"X-Request-Id: $h#$n\" http://127.0.0.1 2>&1 | tr '\\n' ' ')
    echo \"$t probe $h#$n $r\" >>/tmp/probe.log
  done
  sleep 0.025
done
touch /tmp/probe.done",
            hosts.join(" ")
        );
        docker([
            "exec",
            "--detach",
            &self.container_name(index)?,
            "sh",
            "-c",
            &script,
        ])
    }

    /// Stop the `start_probe` loop on Machine `index` and return its lines.
    pub fn stop_probe(&self, index: usize) -> Result<Vec<String>, TestkitError> {
        let log = self.machine_shell(
            index,
            "touch /tmp/probe.stop; while [ ! -e /tmp/probe.done ]; do sleep 0.1; done; cat /tmp/probe.log",
        )?;
        Ok(log.lines().map(str::to_owned).collect())
    }

    /// Every Machine's ployzd log, Ingress Proxy (Caddy) log and Docker container events, plus
    /// `extra` lines that start with an RFC 3339 time, merged into one time-ordered timeline.
    pub fn timeline(&self, extra: &[String]) -> Result<Vec<String>, TestkitError> {
        let mut lines = extra
            .iter()
            .filter_map(|line| line.split_once(' '))
            .map(|(time, rest)| format!("{} {rest}", fixed_width_time(time)))
            .collect::<Vec<_>>();
        for index in 0..self.plan.machines.len() {
            let machine = self.plan.machine_name(index);
            let logs = docker_output(["logs", "--timestamps", machine.as_str()])?;
            let caddy = self.machine_shell(
                index,
                "for c in $(docker ps -a --format '{{.ID}} {{.Image}}' | awk '$2 ~ /caddy/ {print $1}'); do docker logs --timestamps $c 2>&1; done",
            )?;
            let events = self.machine_shell(
                index,
                "docker events --since 0 --until $(date +%s) --filter type=container --format '{{.TimeNano}} {{.Action}} {{.Actor.Attributes.name}} {{.Actor.ID}}'",
            )?;
            let sources = [
                ("ployzd", String::from_utf8_lossy(&logs.stdout).into_owned()),
                ("ployzd", String::from_utf8_lossy(&logs.stderr).into_owned()),
                ("caddy", caddy),
            ];
            for (source, text) in &sources {
                lines.extend(text.lines().filter_map(|line| {
                    let (time, rest) = line.split_once(' ')?;
                    Some(format!(
                        "{} {machine} {source} {rest}",
                        fixed_width_time(time)
                    ))
                }));
            }
            lines.extend(events.lines().filter_map(|line| {
                let (nanos, rest) = line.split_once(' ')?;
                let time =
                    time::OffsetDateTime::from_unix_timestamp_nanos(nanos.parse().ok()?).ok()?;
                Some(format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z {machine} docker {rest}",
                    time.year(),
                    u8::from(time.month()),
                    time.day(),
                    time.hour(),
                    time.minute(),
                    time.second(),
                    time.nanosecond()
                ))
            }));
        }
        lines.sort();
        Ok(lines)
    }

    pub fn container_network_shell(
        &self,
        machine_index: usize,
        container_id: &ContainerId,
        script: &str,
    ) -> Result<String, TestkitError> {
        self.machine_shell(
            machine_index,
            &format!(
                "pid=$(docker inspect --format '{{{{.State.Pid}}}}' {container_id}); nsenter --target \"$pid\" --net sh -c {}",
                shell::quote(script)
            ),
        )
    }

    async fn wait_phase(
        &self,
        index: usize,
        phase: LocalMachinePhase,
        timeout: Duration,
    ) -> Result<ployz_core::MachineDetails, TestkitError> {
        poll_until(timeout, "Machine reaches the phase", async || {
            self.inspect(index)
                .await
                .ok()
                .filter(|details| details.phase == phase)
        })
        .await
        .map_err(|_| self.readiness_timeout(index))
    }

    async fn wait_machine_count(
        &self,
        index: usize,
        count: usize,
        timeout: Duration,
    ) -> Result<(), TestkitError> {
        poll_until(timeout, "every Machine is Up", async || {
            self.machines(index).await.is_ok_and(|machines| {
                machines.len() == count
                    && machines
                        .iter()
                        .all(|machine| machine.membership == MembershipObservation::Up)
            })
        })
        .await
        .map_err(|_| self.readiness_timeout(index))
    }

    /// Waits on each actor's raw head: `inspect` stops an actor below its first gap, so
    /// it cannot show replication past the known gap this barrier holds open.
    async fn wait_store_version(
        &self,
        index: usize,
        target: &BTreeMap<String, i64>,
        timeout: Duration,
    ) -> Result<(), TestkitError> {
        poll_until(timeout, "store version reaches the target", async || {
            self.raw_store_version(index)
                .is_ok_and(|current| version_reached(&current, target))
        })
        .await
        .map_err(|_| self.readiness_timeout(index))
    }

    fn raw_store_version(&self, index: usize) -> Result<BTreeMap<String, i64>, TestkitError> {
        let output = self.corrosion_request(
            index,
            "v1/queries",
            r#"{"query":"SELECT lower(hex(site_id)), db_version FROM crsql_db_versions","params":[]}"#,
        )?;
        let mut versions = BTreeMap::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if let Some([actor, version]) = event
                .get("row")
                .and_then(|row| row.get(1))
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice)
                && let (Some(actor), Some(version)) = (actor.as_str(), version.as_i64())
            {
                versions.insert(actor.to_owned(), version);
            }
        }
        Ok(versions)
    }

    pub async fn inspect(&self, index: usize) -> Result<ployz_core::MachineDetails, TestkitError> {
        let mut client = self.client(index).await?;
        Ok(response(
            client
                .inspect(op::Inspect::into_request(InspectRequest::default()).encode()?)
                .await?
                .into_inner(),
        )?
        .decode::<op::Inspect>()?)
    }

    async fn client(
        &self,
        index: usize,
    ) -> Result<MachineRpcClient<tonic::transport::Channel>, TestkitError> {
        let port = self.machine(index)?.api_port;
        MachineRpcClient::connect(format!("http://127.0.0.1:{port}"))
            .await
            .map_err(|error| TestkitError::Rpc(error.to_string()))
    }

    pub fn endpoint(&self, index: usize) -> Result<AdvertisedEndpoint, TestkitError> {
        let name = self.container_name(index)?;
        let output = docker_output([
            "inspect",
            "--format",
            "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            &name,
        ])?;
        if !output.status.success() {
            return Err(command_error(output));
        }
        let address = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .map_err(|_| TestkitError::Rpc("Docker returned an invalid Machine IP".into()))?;
        Ok(AdvertisedEndpoint(std::net::SocketAddr::new(
            address, 51820,
        )))
    }

    fn machine(&self, index: usize) -> Result<&MachinePlan, TestkitError> {
        self.plan
            .machines
            .get(index)
            .ok_or(TestkitError::MachineIndex(index))
    }

    fn readiness_timeout(&self, index: usize) -> TestkitError {
        match self.container_name(index) {
            Ok(name) => {
                let logs = self.logs(index).unwrap_or_default();
                let tail = logs.lines().rev().take(5).collect::<Vec<_>>();
                TestkitError::ReadinessTimeout {
                    name,
                    last_lines: tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
                }
            }
            Err(error) => error,
        }
    }

    fn container_name(&self, index: usize) -> Result<String, TestkitError> {
        self.machine(index)?;
        Ok(self.plan.machine_name(index))
    }

    pub fn teardown(&self) -> Result<(), TestkitError> {
        let filters = self.plan.teardown_filters();
        let listed = docker_output([
            "ps",
            "--all",
            "--quiet",
            "--filter",
            &filters[0],
            "--filter",
            &filters[1],
        ])?;
        for id in String::from_utf8_lossy(&listed.stdout).split_whitespace() {
            docker(["rm", "--force", "--volumes", id])?;
        }
        let network = self.plan.network();
        match docker_output(["network", "rm", &network]) {
            Ok(output)
                if output.status.success()
                    || String::from_utf8_lossy(&output.stderr).contains("not found") =>
            {
                if let Ok(mut ports) = RESERVED_PORTS.lock() {
                    for machine in &self.plan.machines {
                        ports.remove(&machine.api_port);
                    }
                }
                Ok(())
            }
            Ok(output) => Err(command_error(output)),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = self.teardown();
    }
}

fn docker<I, S>(args: I) -> Result<(), TestkitError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = docker_output(args)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_error(output))
    }
}

fn docker_output<I, S>(args: I) -> Result<Output, TestkitError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new("docker")
        .args(args)
        .output()
        .map_err(TestkitError::DockerIo)
}

/// Pad an RFC 3339 time's fraction to nine digits so times sort as strings.
fn fixed_width_time(time: &str) -> String {
    let time = time.trim_end_matches('Z');
    let (seconds, fraction) = time.split_once('.').unwrap_or((time, ""));
    format!("{seconds}.{fraction:0<9}Z")
}

fn command_error(output: Output) -> TestkitError {
    TestkitError::DockerCommand(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}

fn version_reached(current: &BTreeMap<String, i64>, target: &BTreeMap<String, i64>) -> bool {
    target
        .iter()
        .all(|(actor, version)| current.get(actor).is_some_and(|current| current >= version))
}

#[derive(Debug, Error)]
pub enum TestkitError {
    #[error(
        "PLOYZ_TESTKIT_IMAGE is unset; build one from this checkout: PLOYZ_TESTKIT_IMAGE=$(scripts/testkit-image.sh ployz-testkit-checkout:dev)"
    )]
    ImageUnset,
    #[error("invalid Cluster name {0:?}")]
    InvalidClusterName(String),
    #[error("could not allocate a loopback API port: {0}")]
    PortAllocation(io::Error),
    #[error("Docker command could not run: {0}")]
    DockerIo(io::Error),
    #[error("Docker command failed: {0}")]
    DockerCommand(String),
    #[error("Machine {name} did not become ready; its container's last lines:\n{last_lines}")]
    ReadinessTimeout { name: String, last_lines: String },
    #[error("expected {expected} Machines, found {actual}")]
    MachineCount { expected: usize, actual: usize },
    #[error("Machine index {0} is out of range")]
    MachineIndex(usize),
    #[error("Machine API failed: {0}")]
    Rpc(String),
    #[error("could not make the testkit Device key: {0}")]
    DeviceKey(io::Error),
}

impl From<ployz_core::CodecError> for TestkitError {
    fn from(error: ployz_core::CodecError) -> Self {
        Self::Rpc(error.to_string())
    }
}

impl From<ployz_core::ValueError> for TestkitError {
    fn from(error: ployz_core::ValueError) -> Self {
        Self::Rpc(error.to_string())
    }
}

impl From<tonic::Status> for TestkitError {
    fn from(error: tonic::Status) -> Self {
        Self::Rpc(error.to_string())
    }
}

fn response(payload: OpaquePayload) -> Result<RpcResponse, TestkitError> {
    let response = payload.decode_response()?;
    if let RpcResponseBody::Error(error) = &response.body {
        Err(TestkitError::Rpc(error.message.clone()))
    } else {
        Ok(response)
    }
}

async fn enroll(
    client: &mut MachineRpcClient<tonic::transport::Channel>,
    request: EnrollRequest,
) -> Result<(Machine, Option<JoinConfirmation>), TestkitError> {
    match response(
        client
            .enroll(op::Enroll::into_request(request).encode()?)
            .await?
            .into_inner(),
    )?
    .decode::<op::Enroll>()?
    {
        Enrolled::Enrolled {
            machine,
            join_confirmation,
        } => Ok((machine, join_confirmation)),
        Enrolled::Refused { error, .. } => Err(TestkitError::Rpc(error.message)),
    }
}

/// The certificate file, as Caddy names it, that an Ingress Proxy `config` serves `hostname`
/// with, when its HTTPS listener pins one.
#[must_use]
pub fn pinned_certificate(config: &str, hostname: &str) -> Option<String> {
    let config: serde_json::Value = serde_json::from_str(config).ok()?;
    let tag = config
        .pointer("/apps/http/servers")?
        .as_object()?
        .values()
        .filter_map(|server| server.get("tls_connection_policies")?.as_array())
        .flatten()
        .find(|policy| {
            policy
                .pointer("/match/sni/0")
                .and_then(serde_json::Value::as_str)
                == Some(hostname)
        })?
        .pointer("/certificate_selection/any_tag/0")?
        .clone();
    config
        .pointer("/apps/tls/certificates/load_files")?
        .as_array()?
        .iter()
        .find(|file| file.pointer("/tags/0") == Some(&tag))?
        .get("certificate")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_two_isolated_privileged_machines() {
        let plan = ClusterPlan::new("l3-001", 2).unwrap();
        let other = ClusterPlan::new("l3-002", 2).unwrap();
        assert_ne!(plan.network(), other.network());
        assert_ne!(plan.machine_name(0), plan.machine_name(1));
        assert_ne!(plan.machine_name(0), other.machine_name(0));
        let [first, second] = plan.machines.as_slice() else {
            panic!("expected two Machines")
        };
        assert_ne!(first.api_port, second.api_port);
        assert!(plan.machines.iter().all(|machine| {
            machine.environment.get("PLOYZ_ACME_DIRECTORY") == Some(&String::new())
        }));
        // Teardown finds exactly what this Cluster labelled, never another Cluster's.
        let selects = |plan: &ClusterPlan, labels: &BTreeMap<String, String>| {
            plan.teardown_filters().iter().all(|filter| {
                labels
                    .iter()
                    .any(|(key, value)| *filter == format!("label={key}={value}"))
            })
        };
        assert!(selects(&plan, &plan.labels()));
        assert!(!selects(&plan, &other.labels()));
    }

    #[tokio::test]
    async fn join_barrier_init_rejects_the_wrong_machine_count() {
        let cluster = Cluster::planned(ClusterPlan::new("l3-barrier", 1).unwrap()).unwrap();
        assert!(matches!(
            cluster.initialize_two_with_join_barrier().await,
            Err(TestkitError::MachineCount {
                expected: 2,
                actual: 1
            })
        ));
    }

    #[tokio::test]
    async fn initialize_first_reports_an_unavailable_machine() {
        let cluster =
            Cluster::planned(ClusterPlan::new("l3-init-unavailable", 1).unwrap()).unwrap();

        assert!(matches!(
            cluster.initialize_first().await,
            Err(TestkitError::Rpc(_))
        ));
    }

    #[test]
    fn models_unfenced_registration_before_join_without_compensation() {
        use ployz_core::{MachineId, WireGuardPublicKey};

        fn machine(name: &str, key: u8) -> Machine {
            Machine {
                labels: Default::default(),
                accepts_builds: true,
                accepts_services: true,
                accepts_ingress: true,
                id: MachineId::random(),
                name: MachineName::parse(name).unwrap(),
                subnet: format!("10.210.{key}.0/24").parse().unwrap(),
                public_key: WireGuardPublicKey([key; 32]),
                public_ip: None,
                advertised_endpoints: vec![AdvertisedEndpoint(
                    format!("127.0.0.1:{}", MACHINE_API_PORT + u16::from(key))
                        .parse()
                        .unwrap(),
                )],
                runtime: Default::default(),
                join_approval: None,
                build_concurrency: None,
            }
        }

        let first = machine("machine-1", 1);
        let second = machine("machine-2", 2);
        let registration = Registered {
            assigned_machine: second.clone(),
            visible_peers: Vec::new(),
            target_versions: BTreeMap::from([("actor".to_owned(), 7)]),
            sealing_key: None,
            devices: Vec::new(),
            grants: Vec::new(),
            restrictions: None,
        };
        let device = DeviceKey::from_bytes([3; 32]);
        let EnrollAs::Member {
            registration: join,
            pin: Some(pin),
        } = join_request(&first, &registration, device).role
        else {
            panic!("join_request enrolls a member");
        };
        assert_eq!(pin.devices, vec![device]);
        assert_eq!(join.assigned_machine, second);
        assert_eq!(join.visible_peers, vec![first]);
        assert_eq!(join.target_versions.get("actor"), Some(&7));
    }

    #[test]
    fn rejects_an_invalid_cluster_name() {
        assert!(matches!(
            ClusterPlan::new("", 1),
            Err(TestkitError::InvalidClusterName(name)) if name.is_empty()
        ));
        assert!(matches!(
            ClusterPlan::new("has space", 1),
            Err(TestkitError::InvalidClusterName(name)) if name == "has space"
        ));
    }
}
