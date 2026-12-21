use std::{
    collections::BTreeSet,
    io::{self, Write},
    net::Ipv4Addr,
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
};

use ployz_core::{
    CLOUDFLARE_EDGE_PORT, CLOUDFLARE_RANGES, ContractDescription, MANAGEMENT_PORT, MachineSubnet,
    ManagementAddress, RETIRED_FENCE_CAPABILITY, VOLUME_SEND_PORT, WAYPOST_PORT, mesh_cidr,
};

use crate::dns;

use super::{
    DOCKER_NETWORK_NAME, MACHINE_API_PORT, NetworkError, TUNNEL_NETWORK_NAME, UNREGISTRY_PORT,
    WIREGUARD_INTERFACE_NAME, WIREGUARD_PORT,
    bridge::retired::{Fenced, Retired},
    docker_firewall::{Dockerd, Ipv6Off},
};

const INPUT_CHAIN: &str = "PLOYZ-INPUT";
/// One chain per build slot, hooked into OUTPUT, so slots never rewrite each
/// other's fence.
const BUILD_CHAIN: &str = "PLOYZ-BUILD";
/// Hooked first in mangle FORWARD for traffic off any build bridge.
const BUILD_FORWARD_CHAIN: &str = "PLOYZ-BUILD-FORWARD";
/// Hooked first in mangle FORWARD for traffic off the Tunnel Door's bridge.
const TUNNEL_FORWARD_CHAIN: &str = "PLOYZ-TUNNEL-FORWARD";
const RETIRED_CHAIN: &str = "PLOYZ-RETIRED";

/// Each writer here moves hooks from a listing it read first, and a Build's
/// fence runs beside the network's periodic re-apply. One writer at a time
/// keeps that listing true when the restore lands.
static WRITER: Mutex<Writer> = Mutex::new(Writer {
    generation: 0,
    written: None,
});

pub(super) struct Writer {
    /// Names the current [`Installed`] firewall: every install and every removal moves it on.
    generation: u64,
    /// The chains this firewall owns as the kernel listed them right after its last
    /// write. A re-apply that finds them so, with every hook in place, writes nothing.
    written: Option<String>,
}

pub(super) fn writer() -> MutexGuard<'static, Writer> {
    WRITER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`writer`] for a write to a chain the firewall owns. The next re-apply reads its chains
/// afresh, so a fence written since its last pass is restored if something flushes it.
fn owned_writer() -> MutexGuard<'static, Writer> {
    let mut writer = writer();
    writer.written = None;
    writer
}

/// Whether the Docker bridge was fenced from the mesh before the firewall is
/// installed, so the install keeps that fence or says why it can't.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BridgeFence {
    /// The fence went in before the bridge took IPv6. An install that can't keep it
    /// fails, since the bridge's IPv6 would otherwise reach the mesh unfenced.
    Required,
    /// The bridge holds no IPv6, so the install adds the fence only while Docker
    /// filters IPv6.
    IfAvailable,
}

/// A firewall [`apply_firewall_rules`] installed. It applies again only while it
/// is still the current one, so a re-apply queued before a teardown or a later
/// install never puts back rules for addresses this Machine no longer holds.
#[derive(Clone, Copy, Debug)]
pub struct Installed {
    generation: u64,
    subnet: MachineSubnet,
    management_address: ManagementAddress,
    fence: BridgeFence,
}

/// What a re-apply had to put back.
#[derive(Debug, Default)]
pub struct Restored {
    /// Each hook or ordered rule that was missing or no longer first, as
    /// `<table> <chain>: <rule>`, and the TCPMSS clamp when it was missing.
    pub displaced: Vec<String>,
    /// The mesh's nat POSTROUTING RETURN, which Docker displaces with its own
    /// MASQUERADE each time it creates a network or restarts.
    pub behind_docker_nat: Vec<String>,
    /// Whether the pass restored the policy; `false` when the kernel already held it.
    pub wrote: bool,
}

impl Installed {
    /// Apply this firewall again, as [`apply_firewall_rules`] did. `None` when it
    /// was removed or replaced since, and nothing was written.
    ///
    /// # Errors
    ///
    /// Returns an error when an iptables command fails, as [`apply_firewall_rules`]
    /// does.
    pub fn reapply(&self, retired: &Retired) -> Result<Option<Restored>, NetworkError> {
        let fenced = retired.fenced();
        let mut writer = writer();
        if writer.generation != self.generation {
            return Ok(None);
        }
        install(
            self.subnet,
            self.management_address,
            self.fence,
            &fenced,
            &mut writer.written,
        )
        .map(Some)
    }
}

/// Apply the Machine's ingress and forwarding policy, including the private
/// Machine API, Direct Image Transfer and Volume send endpoints on `management_address`.
///
/// Each address family's policy lands in one restore transaction, so a running
/// Machine never passes through a state that admits less or more than either the
/// old policy or the new one. Applying again converges: the Ployz chains are
/// rewritten whole, and each hook and ordered rule goes back to the top of its
/// chain when another tool has displaced or deleted it.
///
/// Returns the firewall now installed, which [`Installed::reapply`] applies
/// again until [`remove_firewall_rules`] or the next install.
///
/// # Errors
///
/// Returns an error when an iptables command cannot be executed or rejects a
/// required rule, or when `fence` is [`BridgeFence::Required`] and Docker no
/// longer filters IPv6.
pub fn apply_firewall_rules(
    subnet: MachineSubnet,
    management_address: ManagementAddress,
    fence: BridgeFence,
    retired: &Retired,
) -> Result<Installed, NetworkError> {
    let fenced = retired.fenced();
    let mut writer = writer();
    writer.generation += 1;
    writer.written = None;
    install(
        subnet,
        management_address,
        fence,
        &fenced,
        &mut writer.written,
    )?;
    // Nothing puts an earlier daemon's hooks back, so they go once, here.
    for hook in hooks(subnet) {
        if hook.place == Place::Retired {
            hook.delete()?;
        }
    }
    Ok(Installed {
        generation: writer.generation,
        subnet,
        management_address,
        fence,
    })
}

fn install(
    subnet: MachineSubnet,
    management_address: ManagementAddress,
    fence: BridgeFence,
    fenced: &Fenced<'_>,
    written: &mut Option<String>,
) -> Result<Restored, NetworkError> {
    let mut restored = Restored::default();
    let hooks = hooks(subnet);
    let placed = |place| hooks.iter().filter(move |hook: &&Hook| hook.place == place);
    let dockerd = Dockerd::find();
    let ipv4_listing = Listing::read("iptables")?;
    let ipv6_listing = Listing::read("ip6tables")?;
    let ipv4 = ipv4_input(subnet.gateway().0);
    let mut ipv4_document =
        Chain::input().document(&ipv4_listing, &ipv4, &[], &mut restored.displaced)?;
    ipv4_document.push_str(&format!("*filter\n{}COMMIT\n", retired_chain(fenced)));
    for hook in placed(Place::BehindDockerNat) {
        ipv4_document.push_str(&hook.document(&ipv4_listing, &mut restored.behind_docker_nat)?);
    }
    let moved = &mut restored.displaced;
    ipv4_document.push_str(&sections(&ipv4_listing, &hooks, moved)?);
    // The tunnel's hook first, so the build hook's insert lands above it.
    ipv4_document.push_str(&tunnel_forward_document(
        &ipv4_listing,
        &ipv4_tunnel_forwarding(),
        moved,
    )?);
    ipv4_document.push_str(&build_forward_document(
        &ipv4_listing,
        &ipv4_build_forwarding(),
        moved,
    )?);
    let mut ipv6_document = Chain::input().document(
        &ipv6_listing,
        &management_policy(management_address),
        &[],
        moved,
    )?;
    if keeps_fence(fence, ipv6_firewall(&dockerd, &ipv6_listing))? {
        for hook in placed(Place::Fence) {
            ipv6_document.push_str(&hook.document(&ipv6_listing, moved)?);
        }
    }
    ipv6_document.push_str(&sections(&ipv6_listing, &hooks, moved)?);
    // The tunnel's hook first, so the build hook's insert lands above it.
    ipv6_document.push_str(&tunnel_forward_document(
        &ipv6_listing,
        &ipv6_tunnel_forwarding(),
        moved,
    )?);
    ipv6_document.push_str(&build_forward_document(
        &ipv6_listing,
        &ipv6_build_forwarding(),
        moved,
    )?);
    let in_place = restored.displaced.is_empty()
        && restored.behind_docker_nat.is_empty()
        && written.as_deref() == Some(owned(&ipv4_listing, &ipv6_listing).as_str());
    if !in_place {
        *written = None;
        restore("iptables", &ipv4_document)?;
        restore("ip6tables", &ipv6_document)?;
        restored.wrote = true;
        *written = Some(owned(
            &Listing::read("iptables")?,
            &Listing::read("ip6tables")?,
        ));
    }
    for hook in placed(Place::Appended) {
        hook.append(&ipv4_listing, &mut restored.displaced);
    }
    docker_forwards_through_user(dockerd.as_ref().ok(), &ipv4_listing)?;
    filter_bridged()?;
    Ok(restored)
}

/// One family's tables as `<program>-save` printed them, read once so a pass that finds
/// everything in place forks nothing more. Its rules read as `-S` prints them.
struct Listing {
    program: &'static str,
    text: String,
}

impl Listing {
    fn read(program: &'static str) -> Result<Self, NetworkError> {
        let output = super::checked_command(&format!("{program}-save"), &[])?;
        Ok(Self {
            program,
            text: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
    }

    /// `table`'s chains and rules; empty when the family has no such table loaded.
    fn table(&self, table: &str) -> &str {
        let header = format!("*{table}");
        let mut offset = 0;
        let mut start = None;
        for line in self.text.split_inclusive('\n') {
            let end = offset + line.len();
            match start {
                None if line.trim_end() == header => start = Some(end),
                Some(start) if line.trim_end() == "COMMIT" => return &self.text[start..offset],
                _ => {}
            }
            offset = end;
        }
        start.map_or("", |start| &self.text[start..])
    }

    fn rules(&self, table: &str, chain: &str) -> Vec<&str> {
        let appended = format!("-A {chain}");
        self.table(table)
            .lines()
            .filter(|line| {
                line.strip_prefix(&appended)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            })
            .collect()
    }

    fn has_chain(&self, table: &str, chain: &str) -> bool {
        let declared = format!(":{chain}");
        self.table(table)
            .lines()
            .any(|line| line.split(' ').next() == Some(declared.as_str()))
    }
}

/// Owned chain declarations (without live counters) and rules, to detect external edits.
fn owned(ipv4: &Listing, ipv6: &Listing) -> String {
    let owns = |name: &str| {
        [
            INPUT_CHAIN,
            RETIRED_CHAIN,
            BUILD_FORWARD_CHAIN,
            TUNNEL_FORWARD_CHAIN,
        ]
        .contains(&name)
    };
    let mut lines = String::new();
    for listing in [ipv4, ipv6] {
        lines.push_str(listing.program);
        lines.push('\n');
        for line in listing.text.lines() {
            if let Some(chain) = line.strip_prefix(':') {
                let name = chain.split(' ').next().unwrap_or_default();
                if owns(name) {
                    lines.push_str(&format!(":{name}\n"));
                }
            } else if line
                .strip_prefix("-A ")
                .is_some_and(|rule| owns(rule.split(' ').next().unwrap_or_default()))
            {
                lines.push_str(line);
                lines.push('\n');
            }
        }
    }
    lines
}

/// A rule this firewall puts in a chain it doesn't own.
struct Hook {
    program: &'static str,
    table: &'static str,
    chain: &'static str,
    rule: String,
    place: Place,
}

/// How an install puts a [`Hook`] in place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Place {
    /// First in its chain, in its family's restore. Docker displaces it with its own
    /// MASQUERADE each time it creates a network or restarts, so its moves are
    /// recorded apart.
    BehindDockerNat,
    First,
    /// First in its chain, in its family's restore, while the install keeps the fence
    /// (see [`keeps_fence`]). Removed while its chain exists.
    Fence,
    /// Appended outside the restore (see [`Hook::append`]).
    Appended,
    /// An earlier daemon's: every install and every removal deletes it.
    Retired,
}

/// Every hook, in the order a removal deletes them.
fn hooks(subnet: MachineSubnet) -> Vec<Hook> {
    let mut hooks = vec![
        retired_hook(),
        mesh_into_bridge(),
        Hook {
            program: "ip6tables",
            table: "filter",
            chain: "DOCKER-USER",
            rule: format!("-i {DOCKER_NETWORK_NAME} -o {WIREGUARD_INTERFACE_NAME} -j DROP"),
            place: Place::Retired,
        },
        Hook {
            program: "iptables",
            table: "nat",
            chain: "POSTROUTING",
            rule: format!("-s {subnet} -o {WIREGUARD_INTERFACE_NAME} -j RETURN"),
            place: Place::BehindDockerNat,
        },
    ];
    hooks.extend(loose_build_forwarding().map(|rule| Hook {
        program: "iptables",
        table: "mangle",
        chain: "FORWARD",
        rule,
        place: Place::Retired,
    }));
    hooks.push(mss_clamp());
    hooks.push(container_mesh_fence());
    hooks
}

fn retired_hook() -> Hook {
    Hook {
        program: "iptables",
        table: "filter",
        chain: "DOCKER-USER",
        rule: format!("-o {DOCKER_NETWORK_NAME} -j {RETIRED_CHAIN}"),
        place: Place::First,
    }
}

/// A SYN alone matches, so a flow that was open before its Container went keeps draining.
fn retired_chain(fenced: &BTreeSet<Ipv4Addr>) -> String {
    let mut chain = format!(":{RETIRED_CHAIN} - [0:0]\n");
    for address in fenced {
        chain.push_str(&format!(
            "-A {RETIRED_CHAIN} -d {address}/32 -p tcp -m tcp --tcp-flags FIN,SYN,RST,ACK SYN -j REJECT --reject-with tcp-reset\n"
        ));
    }
    chain
}

fn retired_listing(listing: &str) -> BTreeSet<Ipv4Addr> {
    let rule = format!("-A {RETIRED_CHAIN} -d ");
    listing
        .lines()
        .filter_map(|line| {
            line.strip_prefix(&rule)?
                .split(['/', ' '])
                .next()?
                .parse()
                .ok()
        })
        .collect()
}

pub(super) fn write_retired(
    fenced: &mut Fenced<'_>,
    next: BTreeSet<Ipv4Addr>,
) -> Result<(), NetworkError> {
    let _writer = owned_writer();
    restore(
        "iptables",
        &format!("*filter\n{}COMMIT\n", retired_chain(&next)),
    )?;
    fenced.set(next);
    Ok(())
}

pub(super) fn rebuild_retired(
    fenced: &mut Fenced<'_>,
    held: Option<&BTreeSet<Ipv4Addr>>,
) -> Result<(), NetworkError> {
    let _writer = owned_writer();
    let Some(held) = held else {
        restore(
            "iptables",
            &format!("*filter\n{}COMMIT\n", retired_chain(&BTreeSet::new())),
        )?;
        fenced.set(BTreeSet::new());
        return Ok(());
    };
    #[expect(
        clippy::disallowed_methods,
        reason = "-w LOCK_WAIT bounds iptables' wait for the xtables lock, and it waits on nothing else"
    )]
    let output = Command::new("iptables")
        .args(waiting(&["-t", "filter", "-S", RETIRED_CHAIN]))
        .output()?;
    let in_kernel = match output.status.code() {
        Some(0) => retired_listing(&String::from_utf8_lossy(&output.stdout)),
        // iptables exits 1 for a chain it doesn't have, as after a reboot.
        Some(1) => BTreeSet::new(),
        _ => return Err(NetworkError::failed("iptables".as_ref(), &output)),
    };
    let rebuilt = ployz_decide::retired_fence::rebuild(&in_kernel, held);
    restore(
        "iptables",
        &format!("*filter\n{}COMMIT\n", retired_chain(&rebuilt)),
    )?;
    fenced.set(rebuilt);
    Ok(())
}

/// Docker 28.0 and later drop routed traffic to a Container port nothing publishes, so a
/// peer's Containers reach this Server's only through this accept.
fn mesh_into_bridge() -> Hook {
    Hook {
        program: "iptables",
        table: "filter",
        chain: "DOCKER-USER",
        rule: format!("-i {WIREGUARD_INTERFACE_NAME} -o {DOCKER_NETWORK_NAME} -j ACCEPT"),
        place: Place::First,
    }
}

fn sections(
    listing: &Listing,
    hooks: &[Hook],
    moved: &mut Vec<String>,
) -> Result<String, NetworkError> {
    let first: Vec<&Hook> = hooks
        .iter()
        .filter(|hook| hook.program == listing.program && hook.place == Place::First)
        .collect();
    let tables: BTreeSet<&str> = first.iter().map(|hook| hook.table).collect();
    let mut document = String::new();
    for table in tables {
        let in_table: Vec<&Hook> = first
            .iter()
            .copied()
            .filter(|hook| hook.table == table)
            .collect();
        document.push_str(&table_section(
            table,
            listing.table(table),
            &in_table,
            moved,
        ));
    }
    Ok(document)
}

fn table_section(table: &str, listing: &str, first: &[&Hook], moved: &mut Vec<String>) -> String {
    let rules: Vec<(&str, &str)> = listing
        .lines()
        .filter_map(|line| line.trim_end().strip_prefix("-A ")?.split_once(' '))
        .collect();
    let mut lines = String::new();
    let hooked: BTreeSet<&str> = first.iter().map(|hook| hook.chain).collect();
    for chain in hooked {
        let wanted: Vec<&str> = first
            .iter()
            .filter(|hook| hook.chain == chain)
            .map(|hook| hook.rule.as_str())
            .collect();
        let in_chain: Vec<&str> = rules
            .iter()
            .filter(|(listed, _)| *listed == chain)
            .map(|(_, rule)| *rule)
            .collect();
        if in_chain.starts_with(&wanted) {
            continue;
        }
        for (position, rule) in wanted.iter().enumerate() {
            if in_chain.get(position) != Some(rule) {
                moved.push(format!("{table} {chain}: {rule}"));
            }
        }
        for rule in in_chain.iter().filter(|rule| wanted.contains(rule)) {
            lines.push_str(&format!("-D {chain} {rule}\n"));
        }
        for (position, rule) in wanted.iter().enumerate() {
            lines.push_str(&format!("-I {chain} {} {rule}\n", position + 1));
        }
    }
    if lines.is_empty() {
        lines
    } else {
        format!("*{table}\n{lines}COMMIT\n")
    }
}

impl Hook {
    fn words(&self) -> Vec<&str> {
        self.rule.split(' ').collect()
    }

    /// Restore lines that put this hook first in its chain, in a section of their own;
    /// none when it already is.
    fn document(&self, listing: &Listing, moved: &mut Vec<String>) -> Result<String, NetworkError> {
        let moves = move_to_top(listing, self.table, self.chain, &self.rule, moved)?;
        Ok(if moves.is_empty() {
            moves
        } else {
            format!("*{}\n{moves}COMMIT\n", self.table)
        })
    }

    /// Append this hook outside the policy's restore: a kernel without the TCPMSS target
    /// loses only the clamp, and the route MTU still covers the Machine's own TCP. An
    /// added hook is recorded in `moved`.
    fn append(&self, listing: &Listing, moved: &mut Vec<String>) {
        let words = self.words();
        let listed = format!("-A {} {}", self.chain, self.rule);
        if listing
            .rules(self.table, self.chain)
            .contains(&listed.as_str())
        {
            return;
        }
        let added = rule_exists(self.program, self.table, self.chain, &words).and_then(|exists| {
            if exists {
                return Ok(false);
            }
            let mut append = vec!["-t", self.table, "-A", self.chain];
            append.extend_from_slice(&words);
            xtables(self.program, &append).map(|_| true)
        });
        match added {
            Ok(true) => moved.push(format!("{} {}: {}", self.table, self.chain, self.rule)),
            Ok(false) => {}
            Err(error) => eprintln!(
                "failed to clamp container TCP to the mesh path MTU: {error}",
                error = ployz_core::error_chain::inline(&error),
            ),
        }
    }

    fn delete(&self) -> Result<(), NetworkError> {
        delete_rule(self.program, self.table, self.chain, &self.words())
    }
}

/// Whether an install adds the mesh fence, given what the Docker probe found.
fn keeps_fence(fence: BridgeFence, probe: Result<(), Ipv6Off>) -> Result<bool, NetworkError> {
    match (fence, probe) {
        (_, Ok(())) => Ok(true),
        (BridgeFence::IfAvailable, Err(_)) => Ok(false),
        (BridgeFence::Required, Err(off)) => Err(NetworkError::BridgeUnfenced {
            cause: off.to_string(),
        }),
    }
}

/// A Service Container's TCP to a peer's Service crosses this Machine's router. Its SYN
/// and SYN-ACK leave over WireGuard clamped to the MTU of the peer's route, which the
/// path probe lowers on a path that loses large packets, so the far end sends this
/// container segments that cross. The container's own segments are bounded by the
/// route MTU as they're forwarded. On a full route it changes nothing. Container IPv6 never enters the mesh
/// (see [`container_mesh_fence`]), so IPv4 is the whole of it.
fn mss_clamp() -> Hook {
    Hook {
        program: "iptables",
        table: "mangle",
        chain: "FORWARD",
        rule: format!(
            "-o {WIREGUARD_INTERFACE_NAME} -p tcp -m tcp --tcp-flags SYN,RST SYN -j TCPMSS --clamp-mss-to-pmtu"
        ),
        place: Place::Appended,
    }
}

/// Docker's NAT66 would rewrite a container's IPv6 into the mesh to this Machine's
/// management address, which every peer trusts. Nothing in the mesh dials a
/// container over IPv6, so even replies drop: a container can forge the state of a
/// DNAT'd connection through hairpin NAT. Container IPv4 into the mesh keeps its own
/// source and reaches only containers, so it stays open.
fn container_mesh_fence() -> Hook {
    Hook {
        program: "ip6tables",
        table: "filter",
        chain: "DOCKER-USER",
        rule: format!("! -i {WIREGUARD_INTERFACE_NAME} -o {WIREGUARD_INTERFACE_NAME} -j DROP"),
        place: Place::Fence,
    }
}

/// Bridged traffic between two Containers on this Server reaches iptables only through
/// `br_netfilter` and its two sysctls. Docker leaves the module unloaded on some hosts, and
/// a sysctl.d file applied when it loads, or later, can turn a sysctl off, so each install
/// checks both and says what it had to turn back on. A host without IPv6 may have no
/// IPv6 sysctl.
fn filter_bridged() -> Result<(), NetworkError> {
    let sysctl = |family| format!("/proc/sys/net/bridge/bridge-nf-call-{family}");
    let mut turned_on = Vec::new();
    if !Path::new(&sysctl("iptables")).exists() {
        #[expect(
            clippy::disallowed_methods,
            reason = "modprobe br_netfilter returns once the kernel has loaded the module, and runs only when it is missing"
        )]
        let cause = match Command::new("modprobe").arg("br_netfilter").output() {
            Ok(output) if output.status.success() => None,
            Ok(output) => Some(format!(
                "`modprobe br_netfilter` failed: {}. This kernel may not have the module. Once it loads, `systemctl start docker` and `systemctl restart ployz`",
                String::from_utf8_lossy(&output.stderr).trim()
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(
                "modprobe isn't installed to load it. Install the kmod package and run `modprobe br_netfilter`, then `systemctl start docker` and `systemctl restart ployz`"
                    .to_owned(),
            ),
            Err(error) => Some(format!("`modprobe br_netfilter` couldn't run: {error}")),
        };
        if let Some(cause) = cause {
            return Err(NetworkError::BridgeFilterMissing { cause });
        }
        turned_on.push("loaded br_netfilter".to_owned());
    }
    for family in ["iptables", "ip6tables"] {
        let path = sysctl(family);
        let value = match std::fs::read_to_string(&path) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound && family == "ip6tables" => {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if value.trim() != "1" {
            turn_on(family, &path)?;
            turned_on.push(format!("set net.bridge.bridge-nf-call-{family}=1"));
        }
    }
    if !turned_on.is_empty() {
        eprintln!(
            "traffic between Containers on the {DOCKER_NETWORK_NAME} network skipped the firewall, so Ployz turned it back on: {}",
            turned_on.join("; "),
        );
    }
    Ok(())
}

/// Under an older release's `ployz.service`, which an older upgrade worker leaves in place,
/// /proc/sys is read-only to the daemon, so systemd sets the sysctl from outside the sandbox.
fn turn_on(family: &str, path: &str) -> Result<(), NetworkError> {
    match std::fs::write(path, "1") {
        Err(error) if error.kind() == io::ErrorKind::ReadOnlyFilesystem => {
            let setting = format!("net.bridge.bridge-nf-call-{family}=1");
            super::checked_command(
                "systemd-run",
                &["--wait", "--collect", "--quiet", "sysctl", "-w", &setting],
            )
            .map(drop)
        }
        written => Ok(written?),
    }
}

/// Docker sends forwarded IPv4 through DOCKER-USER, where the mesh's accept hooks, only with
/// its iptables firewall backend. Without that jump nothing this firewall hooks there runs.
fn docker_forwards_through_user(
    dockerd: Option<&Dockerd>,
    ipv4: &Listing,
) -> Result<(), NetworkError> {
    // Docker keeps the old jump when it moves to nftables, so the jump alone proves nothing.
    if let Some(cause) = dockerd.and_then(Dockerd::ipv4_off) {
        return Err(NetworkError::DockerFirewallBackend { cause: Some(cause) });
    }
    if forwards_through_user(ipv4.table("filter")) {
        Ok(())
    } else {
        Err(NetworkError::DockerFirewallBackend { cause: None })
    }
}

/// Whether `iptables -S FORWARD` jumps to DOCKER-USER.
fn forwards_through_user(listing: &str) -> bool {
    listing
        .lines()
        .any(|line| line.trim_end() == "-A FORWARD -j DOCKER-USER")
}

/// Docker filters IPv6 itself, so DOCKER-USER exists for the mesh fence. Without it
/// the bridge gets no IPv6. The chain outlives a Docker restart that turns
/// ip6tables off, so dockerd's own settings decide, and name the cause first.
pub(super) fn docker_ipv6_firewall() -> Result<(), Ipv6Off> {
    Dockerd::find()?.filters_ipv6()?;
    if docker_user_chain() {
        Ok(())
    } else {
        Err(Ipv6Off::NoDockerUserChain)
    }
}

fn ipv6_firewall(dockerd: &Result<Dockerd, Ipv6Off>, ipv6: &Listing) -> Result<(), Ipv6Off> {
    dockerd.as_ref().map_err(Clone::clone)?.filters_ipv6()?;
    if ipv6.has_chain("filter", "DOCKER-USER") {
        Ok(())
    } else {
        Err(Ipv6Off::NoDockerUserChain)
    }
}

pub(super) fn docker_user_chain() -> bool {
    command_succeeds("ip6tables", &["-t", "filter", "-S", "DOCKER-USER"])
}

/// Install the mesh fence on its own, ahead of the rest of the firewall.
///
/// # Errors
///
/// Returns an error when ip6tables rejects the rule.
pub(super) fn fence_container_ipv6() -> Result<(), NetworkError> {
    let _writer = writer();
    let document =
        container_mesh_fence().document(&Listing::read("ip6tables")?, &mut Vec::new())?;
    if document.is_empty() {
        Ok(())
    } else {
        restore("ip6tables", &document)
    }
}

/// Build steps route to the internet, never into the Machine's services, across
/// the mesh, to a cloud metadata service or to a private network. Mangle runs
/// before BuildKit's CNI accepts its own bridge's traffic in filter. DNS passes
/// to any resolver, since the host's may sit on the LAN or on link-local. A port
/// published on a public address passes, DNAT'd to its container; one the step
/// reached through a private address drops on that original destination.
/// Untracked traffic has no original destination, so the closing drops match
/// its destination instead.
fn ipv4_build_forwarding() -> Vec<String> {
    let mut rules = vec![
        format!("-o {WIREGUARD_INTERFACE_NAME} -j DROP"),
        format!("-o {DOCKER_NETWORK_NAME} -m conntrack ! --ctstate DNAT -j DROP"),
    ];
    rules.extend(dns_returns());
    rules.extend(
        PRIVATE_V4
            .iter()
            .map(|destination| format!("-m conntrack --ctorigdst {destination} -j DROP")),
    );
    rules.push("-m conntrack --ctstate DNAT -j RETURN".to_owned());
    rules.extend(
        PRIVATE_V4
            .iter()
            .map(|destination| format!("-d {destination} -j DROP")),
    );
    rules
}

/// Link-local, RFC1918, CGNAT, and Azure's WireServer, which hands out VM
/// configuration from a public address.
const PRIVATE_V4: [&str; 6] = [
    LINK_LOCAL,
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "168.63.129.16/32",
];

/// Unique local and link-local addresses.
const PRIVATE_V6: [&str; 2] = ["fc00::/7", "fe80::/10"];

/// Build steps have no IPv6 route today; this holds if they ever get one.
fn ipv6_build_forwarding() -> Vec<String> {
    let mut rules = vec![format!("-o {WIREGUARD_INTERFACE_NAME} -j DROP")];
    rules.extend(dns_returns());
    rules.extend(
        PRIVATE_V6
            .iter()
            .map(|destination| format!("-d {destination} -j DROP")),
    );
    rules
}

fn dns_returns() -> impl Iterator<Item = String> {
    ["udp", "tcp"]
        .into_iter()
        .map(|protocol| format!("-p {protocol} --dport {DNS_PORT} -j RETURN"))
}

/// Loose rules main hooked into mangle FORWARD before this chain. A RETURN
/// from the chain resumes FORWARD, where their link-local drop would still
/// catch DNS to a cloud's link-local resolver.
fn loose_build_forwarding() -> [String; 3] {
    let bridges = build_bridges();
    [
        format!("-i {bridges} -o {DOCKER_NETWORK_NAME} -m conntrack ! --ctstate DNAT -j DROP"),
        format!("-i {bridges} -o {WIREGUARD_INTERFACE_NAME} -j DROP"),
        format!("-i {bridges} -d 169.254.0.0/16 -j DROP"),
    ]
}

/// Every build slot's bridge, as iptables names them.
fn build_bridges() -> String {
    format!("{}+", ployz_build::BUILD_BRIDGE_PREFIX)
}

fn build_forward_document(
    listing: &Listing,
    rules: &[String],
    moved: &mut Vec<String>,
) -> Result<String, NetworkError> {
    Chain::build_forward().document(listing, rules, &[], moved)
}

/// The Tunnel Connector dials whatever origin its tunnel's routes name, and a tunnel
/// managed in Cloudflare's dashboard takes its routes from Cloudflare. So the bridge
/// its Tunnel Origin owns reaches only what the connector itself needs: DNS to the resolver Docker forwards
/// to, which may sit on the LAN or on link-local, and Cloudflare's edge on the
/// tunnel port. Nothing on this Machine, on the mesh or on any other bridge answers
/// it, DNS included.
fn ipv4_tunnel_forwarding() -> Vec<String> {
    let mut rules: Vec<String> = [
        DOCKER_NETWORK_NAME,
        WIREGUARD_INTERFACE_NAME,
        &build_bridges(),
        "docker0",
    ]
    .iter()
    .map(|output| format!("-o {output} -j DROP"))
    .collect();
    rules.extend(dns_returns());
    rules.extend(edge_returns(|range| !range.contains(':')));
    rules.push("-j DROP".to_owned());
    rules
}

/// The bridge takes no IPv6, and nothing it would reach over IPv6 is the connector's.
fn ipv6_tunnel_forwarding() -> Vec<String> {
    vec!["-j DROP".to_owned()]
}

fn edge_returns(family: impl Fn(&str) -> bool) -> impl Iterator<Item = String> {
    CLOUDFLARE_RANGES
        .into_iter()
        .filter(move |range| family(range))
        .flat_map(|range| {
            ["udp", "tcp"].into_iter().map(move |protocol| {
                format!("-d {range} -p {protocol} --dport {CLOUDFLARE_EDGE_PORT} -j RETURN")
            })
        })
}

/// The tunnel's hook goes first in mangle FORWARD but for the build bridges' hook,
/// which matches other interfaces, so neither reapply moves the other. Its document
/// goes before the build one, whose insert at the top then lands above it.
fn tunnel_forward_document(
    listing: &Listing,
    rules: &[String],
    moved: &mut Vec<String>,
) -> Result<String, NetworkError> {
    Chain::tunnel_forward().document(listing, rules, &[Chain::build_forward().jump], moved)
}

const LINK_LOCAL: &str = "169.254.0.0/16";
const DNS_PORT: u16 = 53;

/// Fence one build slot's BuildKit worker. BuildKit runs on the host network,
/// so a Dockerfile `ADD` of a URL would otherwise reach everything the host
/// reaches. Fenced, it gets the internet, DNS, its own image contexts and the
/// mesh image servers, and nothing else on the host or the mesh. Like a build
/// step, it reaches no private address except for DNS. Its `FROM` pulls go
/// through the same fence, so a registry or mirror at a private address is out
/// of reach too.
///
/// Each family's chain and its OUTPUT hook land in one restore transaction.
/// The hook goes first in OUTPUT, ahead of any loopback accept.
///
/// # Errors
///
/// Returns why the fence could not be installed. The Build must not solve.
pub fn fence_builder(fence: &ployz_build::Fence) -> Result<(), String> {
    let _writer = owned_writer();
    let mut moved = Vec::new();
    let chain = Chain::build_fence(fence.slot);
    for (program, rules, forwarding) in [
        ("iptables", ipv4_fence(fence), ipv4_build_forwarding()),
        ("ip6tables", ipv6_fence(fence), ipv6_build_forwarding()),
    ] {
        Listing::read(program)
            .and_then(|listing| {
                let fence = chain.document(&listing, &rules, &[], &mut moved)?;
                Ok(fence + &build_forward_document(&listing, &forwarding, &mut moved)?)
            })
            .and_then(|document| restore(program, &document))
            .map_err(|error| ployz_core::error_chain::inline(&error))?;
    }
    Ok(())
}

/// Loopback DNS passes, then `drops` fall on the worker's sockets alone, then
/// DNS to any other address passes, since the host's resolver may sit on the
/// LAN or on link-local, then `private` drops. The cgroup sits on each drop,
/// not on a leading RETURN: a SYN-ACK or reset the kernel sends without a full
/// socket never matches a cgroup, so a negated match would fence every host
/// listener's replies.
fn fenced(
    fence: &ployz_build::Fence,
    loopback: &str,
    allowed: Vec<String>,
    drops: &[String],
    private: &[&str],
) -> Vec<String> {
    let mut rules: Vec<String> = ["udp", "tcp"]
        .iter()
        .map(|protocol| format!("-d {loopback} -p {protocol} --dport {DNS_PORT} -j RETURN"))
        .collect();
    rules.extend(allowed.into_iter().map(|rule| format!("{rule} -j RETURN")));
    let cgroup = fence.cgroup.as_str();
    rules.push(format!(
        "-m cgroup --path {cgroup} -m addrtype --dst-type LOCAL -j DROP"
    ));
    rules.extend(
        drops
            .iter()
            .map(|rule| format!("-m cgroup --path {cgroup} {rule} -j DROP")),
    );
    rules.extend(dns_returns());
    rules.extend(
        private
            .iter()
            .map(|destination| format!("-m cgroup --path {cgroup} -d {destination} -j DROP")),
    );
    rules
}

/// Docker's embedded DNS, which a host on a user-defined Docker network
/// resolves through, DNATs port 53 to a random port on the same address.
/// Filter OUTPUT sees the new port, so only that address may keep its DNS
/// through a redirect: one anywhere else could open any port to the worker.
const DOCKER_EMBEDDED_DNS: &str = "127.0.0.11/32";

fn ipv4_fence(fence: &ployz_build::Fence) -> Vec<String> {
    let allowed = ["udp", "tcp"]
        .iter()
        .map(|protocol| {
            format!(
                "-d {DOCKER_EMBEDDED_DNS} -p {protocol} -m conntrack --ctorigdst {DOCKER_EMBEDDED_DNS} --ctorigdstport {DNS_PORT}"
            )
        })
        .chain(
            fence
                .image_ports
                .iter()
                .map(|port| format!("-d 127.0.0.1/32 -p tcp --dport {port}")),
        )
        .collect();
    let mut drops: Vec<String> = [
        &build_bridges(),
        DOCKER_NETWORK_NAME,
        WIREGUARD_INTERFACE_NAME,
        "docker0",
    ]
    .iter()
    .map(|output| format!("-o {output}"))
    .collect();
    drops.push(format!("-d {}", ployz_core::DEFAULT_CLUSTER_NETWORK));
    fenced(fence, "127.0.0.0/8", allowed, &drops, &PRIVATE_V4)
}

fn ipv6_fence(fence: &ployz_build::Fence) -> Vec<String> {
    let mesh = mesh_cidr();
    let allowed = vec![format!("-d {mesh} -p tcp --dport {UNREGISTRY_PORT}")];
    let drops = [format!("-d {mesh}")];
    fenced(fence, "::1/128", allowed, &drops, &PRIVATE_V6)
}

/// Build steps run on their slot's bridge and get only the internet, and the Tunnel
/// Connector its bridge: nothing on the host answers either, on any address.
fn mesh_ports() -> Vec<String> {
    let mut rules = vec![
        format!("-i {} -j DROP", build_bridges()),
        format!("-i {TUNNEL_NETWORK_NAME} -j DROP"),
    ];
    rules.extend(
        [WIREGUARD_PORT, MANAGEMENT_PORT]
            .into_iter()
            .map(|port| format!("-p udp --dport {port} -j ACCEPT")),
    );
    rules
}

fn ipv4_input(gateway: Ipv4Addr) -> Vec<String> {
    let dns_port = dns::PORT;
    let mut rules = mesh_ports();
    rules.push(format!("-p udp --dport {WAYPOST_PORT} -j ACCEPT"));
    for protocol in ["udp", "tcp"] {
        rules.push(format!(
            "-i {DOCKER_NETWORK_NAME} -d {gateway} -p {protocol} --dport {dns_port} -j ACCEPT"
        ));
    }
    rules
}

/// Accepts come first: the drops close the management ports to everything the
/// accepts don't name.
fn management_policy(management_address: ManagementAddress) -> Vec<String> {
    let management = format!("{}/128", management_address.0);
    let mesh = mesh_cidr();
    let mut rules = mesh_ports();
    rules.push(format!(
        "! -d {mesh} -p udp --dport {WAYPOST_PORT} -j ACCEPT"
    ));
    let mesh_only = [("tcp", MACHINE_API_PORT), ("udp", WAYPOST_PORT)];
    for (protocol, port) in mesh_only {
        rules.push(format!(
            "-i {WIREGUARD_INTERFACE_NAME} -s {mesh} -p {protocol} --dport {port} -j ACCEPT"
        ));
    }
    for port in [UNREGISTRY_PORT, VOLUME_SEND_PORT] {
        rules.push(format!(
            "-i {WIREGUARD_INTERFACE_NAME} -s {mesh} -d {management} -p tcp --dport {port} -j ACCEPT"
        ));
    }
    rules.push(format!(
        "-i lo -s {management} -d {management} -p tcp --sport {UNREGISTRY_PORT} -j ACCEPT"
    ));
    rules.push(format!(
        "-i lo -d {management} -p tcp --dport {UNREGISTRY_PORT} -j ACCEPT"
    ));
    for (protocol, port) in mesh_only {
        rules.push(format!(
            "-d {management} -p {protocol} --dport {port} -j DROP"
        ));
    }
    for port in [UNREGISTRY_PORT, VOLUME_SEND_PORT] {
        rules.push(format!("-d {management} -p tcp --dport {port} -j DROP"));
    }
    rules
}

/// A Ployz chain, entered from `hook` in `table` by `jump`.
struct Chain {
    table: &'static str,
    hook: &'static str,
    name: String,
    jump: String,
}

impl Chain {
    fn input() -> Self {
        Self {
            table: "filter",
            hook: "INPUT",
            name: INPUT_CHAIN.to_owned(),
            jump: format!("-j {INPUT_CHAIN}"),
        }
    }

    fn build_forward() -> Self {
        Self {
            table: "mangle",
            hook: "FORWARD",
            name: BUILD_FORWARD_CHAIN.to_owned(),
            jump: format!("-i {} -j {BUILD_FORWARD_CHAIN}", build_bridges()),
        }
    }

    fn tunnel_forward() -> Self {
        Self {
            table: "mangle",
            hook: "FORWARD",
            name: TUNNEL_FORWARD_CHAIN.to_owned(),
            jump: format!("-i {TUNNEL_NETWORK_NAME} -j {TUNNEL_FORWARD_CHAIN}"),
        }
    }

    fn build_fence(slot: impl std::fmt::Display) -> Self {
        let name = format!("{BUILD_CHAIN}{slot}");
        Self {
            table: "filter",
            hook: "OUTPUT",
            jump: format!("-j {name}"),
            name,
        }
    }

    fn installed() -> [Self; 3] {
        [Self::input(), Self::build_forward(), Self::tunnel_forward()]
    }

    /// Declaring the chain in a `--noflush` restore replaces its rules in the same
    /// commit that fills it again. The jump goes first in the hook but for the
    /// leading rules among `ahead`.
    fn document(
        &self,
        listing: &Listing,
        rules: &[String],
        ahead: &[String],
        moved: &mut Vec<String>,
    ) -> Result<String, NetworkError> {
        let Self {
            table,
            hook,
            name,
            jump,
        } = self;
        let mut document = format!("*{table}\n:{name} - [0:0]\n");
        for rule in rules {
            document.push_str(&format!("-A {name} {rule}\n"));
        }
        document.push_str(&move_behind(listing, table, hook, jump, ahead, moved)?);
        document.push_str("COMMIT\n");
        Ok(document)
    }

    fn remove(&self, program: &str) -> Result<(), NetworkError> {
        let Self {
            table,
            hook,
            name,
            jump,
        } = self;
        let jump: Vec<&str> = jump.split(' ').collect();
        delete_rule(program, table, hook, &jump)?;
        if command_succeeds(program, &["-t", table, "-n", "-L", name]) {
            xtables(program, &["-t", table, "-F", name])?;
            xtables(program, &["-t", table, "-X", name])?;
        }
        Ok(())
    }
}

/// Restore lines that make `rule` the first in `chain`; none when it already is.
/// A rule that needs them is recorded in `moved`.
fn move_to_top(
    listing: &Listing,
    table: &str,
    chain: &str,
    rule: &str,
    moved: &mut Vec<String>,
) -> Result<String, NetworkError> {
    move_behind(listing, table, chain, rule, &[], moved)
}

/// Restore lines that put `rule` in `chain` right after the leading rules that are
/// among `ahead`, so first but for them; none when it already is there.
fn move_behind(
    listing: &Listing,
    table: &str,
    chain: &str,
    rule: &str,
    ahead: &[String],
    moved: &mut Vec<String>,
) -> Result<String, NetworkError> {
    let appended = |rule: &str| format!("-A {chain} {rule}");
    let rules = listing.rules(table, chain);
    let leading = rules
        .iter()
        .take_while(|line| ahead.iter().any(|rule| **line == appended(rule)))
        .count();
    if rules.get(leading).copied() == Some(appended(rule).as_str()) {
        return Ok(String::new());
    }
    moved.push(format!("{table} {chain}: {rule}"));
    let words: Vec<&str> = rule.split(' ').collect();
    let mut moves = String::new();
    if rules.contains(&appended(rule).as_str())
        || rule_exists(listing.program, table, chain, &words)?
    {
        moves.push_str(&format!("-D {chain} {rule}\n"));
    }
    moves.push_str(&format!("-I {chain} {} {rule}\n", leading + 1));
    Ok(moves)
}

pub(super) fn restore(program: &str, document: &str) -> Result<(), NetworkError> {
    let program = format!("{program}-restore");
    #[expect(
        clippy::disallowed_methods,
        reason = "--wait=LOCK_WAIT bounds iptables-restore's wait for the xtables lock, and it waits on nothing else"
    )]
    let mut child = Command::new(&program)
        .args(["--noflush", &format!("--wait={LOCK_WAIT}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(document.as_bytes())?;
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(NetworkError::failed(program.as_ref(), &output))
    }
}

pub(super) fn remove_firewall_rules(subnet: MachineSubnet) -> Result<(), NetworkError> {
    let mut writer = writer();
    writer.generation += 1;
    writer.written = None;
    let mut failures = Vec::new();
    let mut attempt = |result: Result<(), NetworkError>| {
        if let Err(error) = result {
            failures.push(ployz_core::error_chain::inline(&error));
        }
    };
    for hook in hooks(subnet) {
        // A fence left in a chain Docker abandoned is still ours to remove.
        if hook.place == Place::Fence && !docker_user_chain() {
            continue;
        }
        attempt(hook.delete());
    }
    for program in ["iptables", "ip6tables"] {
        for chain in Chain::installed() {
            attempt(chain.remove(program));
        }
        attempt(remove_build_fences(program));
    }
    attempt(remove_retired_chain());
    if failures.is_empty() {
        Ok(())
    } else {
        Err(NetworkError::Io(std::io::Error::other(failures.join("; "))))
    }
}

pub fn remove_unknown_retired(running: &ContractDescription) -> Result<(), NetworkError> {
    if running.supports(RETIRED_FENCE_CAPABILITY) {
        return Ok(());
    }
    let _writer = owned_writer();
    retired_hook().delete()?;
    remove_retired_chain()
}

fn remove_retired_chain() -> Result<(), NetworkError> {
    if command_succeeds("iptables", &["-t", "filter", "-n", "-L", RETIRED_CHAIN]) {
        xtables("iptables", &["-t", "filter", "-F", RETIRED_CHAIN])?;
        xtables("iptables", &["-t", "filter", "-X", RETIRED_CHAIN])?;
    }
    Ok(())
}

/// Every slot's fence, whichever slots this Machine ever ran.
fn remove_build_fences(program: &str) -> Result<(), NetworkError> {
    let listing = xtables(program, &["-t", "filter", "-S"])?;
    let listing = String::from_utf8_lossy(&listing.stdout);
    let hooks = build_fence_hooks(&listing);
    for chain in &hooks.hooked {
        delete_rule(program, "filter", "OUTPUT", &["-j", chain])?;
    }
    for chain in &hooks.chains {
        xtables(program, &["-t", "filter", "-F", chain])?;
        xtables(program, &["-t", "filter", "-X", chain])?;
    }
    Ok(())
}

#[derive(Debug, Default, Eq, PartialEq)]
struct BuildFenceHooks {
    hooked: Vec<String>,
    chains: Vec<String>,
}

fn build_fence_hooks(listing: &str) -> BuildFenceHooks {
    let slot_chain = |name: &str| {
        name.strip_prefix(BUILD_CHAIN)
            .is_some_and(|slot| !slot.is_empty() && slot.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut hooks = BuildFenceHooks::default();
    for line in listing.lines() {
        if let Some(chain) = line.strip_prefix("-A OUTPUT -j ")
            && slot_chain(chain)
        {
            hooks.hooked.push(chain.to_owned());
        } else if let Some(chain) = line.strip_prefix("-N ")
            && slot_chain(chain)
        {
            hooks.chains.push(chain.to_owned());
        }
    }
    hooks
}

fn delete_rule(program: &str, table: &str, chain: &str, rule: &[&str]) -> Result<(), NetworkError> {
    while rule_exists(program, table, chain, rule)? {
        let mut delete = vec!["-t", table, "-D", chain];
        delete.extend_from_slice(rule);
        xtables(program, &delete)?;
    }
    Ok(())
}

/// Seconds an iptables command waits for the xtables lock before it fails. A
/// held lock fails the step, and the next re-apply tries again.
const LOCK_WAIT: &str = "10";

pub(super) fn xtables(program: &str, args: &[&str]) -> Result<Output, NetworkError> {
    super::checked_command(program, &waiting(args))
}

#[expect(
    clippy::disallowed_methods,
    reason = "-w LOCK_WAIT bounds iptables' wait for the xtables lock, and it waits on nothing else"
)]
pub(super) fn command_succeeds(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(waiting(args))
        .output()
        .is_ok_and(|output| output.status.success())
}

fn waiting<'arg>(args: &[&'arg str]) -> Vec<&'arg str> {
    let mut waiting = vec!["-w", LOCK_WAIT];
    waiting.extend_from_slice(args);
    waiting
}

/// Whether `rule` is in `chain`. iptables exits 1 when the rule or the chain is
/// missing, and 2 when the rule jumps to a chain that doesn't exist yet, so
/// neither can hold it. Any other failure, such as a held lock, is an error
/// rather than a missing rule.
fn rule_exists(
    program: &str,
    table: &str,
    chain: &str,
    rule: &[&str],
) -> Result<bool, NetworkError> {
    let mut args = waiting(&["-t", table, "-C", chain]);
    args.extend_from_slice(rule);
    #[expect(
        clippy::disallowed_methods,
        reason = "-w LOCK_WAIT bounds iptables' wait for the xtables lock, and it waits on nothing else"
    )]
    let output = Command::new(program).args(&args).output()?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1 | 2) => Ok(false),
        _ => Err(NetworkError::failed(program.as_ref(), &output)),
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

    use super::*;

    fn fence(image_ports: Vec<u16>) -> ployz_build::Fence {
        ployz_build::Fence {
            slot: 2,
            cgroup: ployz_build::CgroupPath::new("/system.slice/docker-abc.scope").unwrap(),
            image_ports,
        }
    }

    #[test]
    fn a_required_fence_fails_the_install_when_docker_stops_filtering_ipv6() {
        let error = keeps_fence(BridgeFence::Required, Err(Ipv6Off::NoDockerd)).unwrap_err();
        assert!(matches!(error, NetworkError::BridgeUnfenced { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "the Docker bridge was fenced from the mesh, but the fence can no longer be kept: {}",
                Ipv6Off::NoDockerd
            )
        );
    }

    #[test]
    fn an_available_fence_is_skipped_when_docker_does_not_filter_ipv6() {
        assert!(!keeps_fence(BridgeFence::IfAvailable, Err(Ipv6Off::NoDockerd)).unwrap());
        for fence in [BridgeFence::Required, BridgeFence::IfAvailable] {
            assert!(keeps_fence(fence, Ok(())).unwrap());
        }
    }

    #[test]
    fn the_worker_reaches_dns_and_its_image_contexts_but_nothing_else_on_the_host_or_a_private_network()
     {
        assert_eq!(
            ipv4_fence(&fence(vec![41_234])),
            [
                "-d 127.0.0.0/8 -p udp --dport 53 -j RETURN",
                "-d 127.0.0.0/8 -p tcp --dport 53 -j RETURN",
                "-d 127.0.0.11/32 -p udp -m conntrack --ctorigdst 127.0.0.11/32 --ctorigdstport 53 -j RETURN",
                "-d 127.0.0.11/32 -p tcp -m conntrack --ctorigdst 127.0.0.11/32 --ctorigdstport 53 -j RETURN",
                "-d 127.0.0.1/32 -p tcp --dport 41234 -j RETURN",
                "-m cgroup --path /system.slice/docker-abc.scope -m addrtype --dst-type LOCAL -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -o ployz-build+ -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -o ployz -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -o ployz-wg -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -o docker0 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 10.210.0.0/16 -j DROP",
                "-p udp --dport 53 -j RETURN",
                "-p tcp --dport 53 -j RETURN",
                "-m cgroup --path /system.slice/docker-abc.scope -d 169.254.0.0/16 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 10.0.0.0/8 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 172.16.0.0/12 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 192.168.0.0/16 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 100.64.0.0/10 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d 168.63.129.16/32 -j DROP",
            ]
        );
    }

    #[test]
    fn every_port_a_server_takes_from_anywhere_is_in_the_docs_firewall_table() {
        let dials_fall_back_to_the_relay = format!("UDP {MANAGEMENT_PORT}");
        let rules = [
            ipv4_input(Ipv4Addr::new(10, 210, 0, 1)),
            management_policy(ManagementAddress("fdcc::1".parse().unwrap())),
        ]
        .concat();
        let open: BTreeSet<String> = rules
            .iter()
            .filter(|rule| {
                rule.ends_with("-j ACCEPT") && !rule.contains("-i ") && !rule.contains("-s ")
            })
            .map(|rule| {
                let mut words = rule.split(' ').skip_while(|word| *word != "-p").skip(1);
                let protocol = words.next().unwrap().to_uppercase();
                let port = words.skip_while(|word| *word != "--dport").nth(1).unwrap();
                format!("{protocol} {port}")
            })
            .filter(|port| *port != dials_fall_back_to_the_relay)
            .collect();
        let page = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../docs/user/servers/add-a-server.md"
        ))
        .unwrap();
        let (_, section) = page.split_once("\n## Open the firewall\n").unwrap();
        let section = section.split("\n## ").next().unwrap();
        let listed: Vec<&str> = section
            .lines()
            .filter_map(|line| line.strip_prefix("| "))
            .filter_map(|row| row.split(" |").next())
            .collect();
        let missing: Vec<&String> = open
            .iter()
            .filter(|port| !listed.iter().any(|cell| cell.contains(port.as_str())))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/user/servers/add-a-server.md#open-the-firewall doesn't list {missing:?}, which a Server accepts from any address"
        );
    }

    #[test]
    fn the_loose_build_forwarding_rules_are_the_ones_earlier_daemons_hooked() {
        assert_eq!(
            loose_build_forwarding(),
            [
                "-i ployz-build+ -o ployz -m conntrack ! --ctstate DNAT -j DROP",
                "-i ployz-build+ -o ployz-wg -j DROP",
                "-i ployz-build+ -d 169.254.0.0/16 -j DROP",
            ]
        );
    }

    #[test]
    fn every_build_rule_names_the_bridges_by_the_prefix_builds_create_them_under() {
        let bridges = format!("{}+", ployz_build::BUILD_BRIDGE_PREFIX);
        for rule in loose_build_forwarding() {
            assert!(rule.starts_with(&format!("-i {bridges} ")), "{rule}");
        }
        assert_eq!(
            Chain::build_forward().jump,
            format!("-i {bridges} -j {BUILD_FORWARD_CHAIN}")
        );
        assert_eq!(mesh_ports().first(), Some(&format!("-i {bridges} -j DROP")));
    }

    #[test]
    fn the_worker_reaches_only_the_image_servers_across_the_mesh() {
        assert_eq!(
            ipv6_fence(&fence(vec![41_234])),
            [
                "-d ::1/128 -p udp --dport 53 -j RETURN",
                "-d ::1/128 -p tcp --dport 53 -j RETURN",
                "-d fdcc::/16 -p tcp --dport 7572 -j RETURN",
                "-m cgroup --path /system.slice/docker-abc.scope -m addrtype --dst-type LOCAL -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d fdcc::/16 -j DROP",
                "-p udp --dport 53 -j RETURN",
                "-p tcp --dport 53 -j RETURN",
                "-m cgroup --path /system.slice/docker-abc.scope -d fc00::/7 -j DROP",
                "-m cgroup --path /system.slice/docker-abc.scope -d fe80::/10 -j DROP",
            ]
        );
    }

    #[test]
    fn build_steps_reach_published_ports_and_dns_but_not_the_mesh_metadata_or_a_private_network() {
        assert_eq!(
            ipv4_build_forwarding(),
            [
                "-o ployz-wg -j DROP",
                "-o ployz -m conntrack ! --ctstate DNAT -j DROP",
                "-p udp --dport 53 -j RETURN",
                "-p tcp --dport 53 -j RETURN",
                "-m conntrack --ctorigdst 169.254.0.0/16 -j DROP",
                "-m conntrack --ctorigdst 10.0.0.0/8 -j DROP",
                "-m conntrack --ctorigdst 172.16.0.0/12 -j DROP",
                "-m conntrack --ctorigdst 192.168.0.0/16 -j DROP",
                "-m conntrack --ctorigdst 100.64.0.0/10 -j DROP",
                "-m conntrack --ctorigdst 168.63.129.16/32 -j DROP",
                "-m conntrack --ctstate DNAT -j RETURN",
                "-d 169.254.0.0/16 -j DROP",
                "-d 10.0.0.0/8 -j DROP",
                "-d 172.16.0.0/12 -j DROP",
                "-d 192.168.0.0/16 -j DROP",
                "-d 100.64.0.0/10 -j DROP",
                "-d 168.63.129.16/32 -j DROP",
            ]
        );
    }

    #[test]
    fn containers_never_reach_the_mesh_over_ipv6() {
        assert_eq!(
            container_mesh_fence().rule,
            "! -i ployz-wg -o ployz-wg -j DROP"
        );
    }

    #[test]
    fn build_steps_never_reach_the_mesh_or_a_private_network_over_ipv6() {
        assert_eq!(
            ipv6_build_forwarding(),
            [
                "-o ployz-wg -j DROP",
                "-p udp --dport 53 -j RETURN",
                "-p tcp --dport 53 -j RETURN",
                "-d fc00::/7 -j DROP",
                "-d fe80::/10 -j DROP",
            ]
        );
    }

    #[test]
    fn teardown_finds_every_slots_fence_and_nothing_else() {
        let listing = "-P OUTPUT ACCEPT\n-N PLOYZ-BUILD0\n-N PLOYZ-BUILD12\n-N PLOYZ-BUILDX\n-N PLOYZ-BUILD-FORWARD\n-N PLOYZ-INPUT\n-A OUTPUT -j PLOYZ-BUILD12\n-A OUTPUT -j PLOYZ-BUILD0\n-A OUTPUT -j ufw-before-output\n-A FORWARD -i ployz-build+ -j PLOYZ-BUILD-FORWARD\n-A INPUT -j PLOYZ-INPUT\n";
        assert_eq!(
            build_fence_hooks(listing),
            BuildFenceHooks {
                hooked: vec!["PLOYZ-BUILD12".into(), "PLOYZ-BUILD0".into()],
                chains: vec!["PLOYZ-BUILD0".into(), "PLOYZ-BUILD12".into()],
            }
        );
    }

    #[test]
    fn an_install_puts_the_first_hooks_on_top_of_docker_user_in_order() {
        let behind = "\
-N DOCKER-USER
-A FORWARD -j DOCKER-USER
-A DOCKER-USER -i ployz-wg -o ployz -j ACCEPT
-A DOCKER-USER -o ployz -j PLOYZ-RETIRED
-A DOCKER-USER -j RETURN
";
        let first = [retired_hook(), mesh_into_bridge()];
        let first: Vec<&Hook> = first.iter().collect();
        let mut moved = Vec::new();
        assert_eq!(
            table_section("filter", behind, &first, &mut moved),
            "\
*filter
-D DOCKER-USER -i ployz-wg -o ployz -j ACCEPT
-D DOCKER-USER -o ployz -j PLOYZ-RETIRED
-I DOCKER-USER 1 -o ployz -j PLOYZ-RETIRED
-I DOCKER-USER 2 -i ployz-wg -o ployz -j ACCEPT
COMMIT
"
        );
        assert_eq!(
            moved,
            [
                "filter DOCKER-USER: -o ployz -j PLOYZ-RETIRED",
                "filter DOCKER-USER: -i ployz-wg -o ployz -j ACCEPT"
            ]
        );

        let converged = "\
-N DOCKER-USER
-A FORWARD -j DOCKER-USER
-A DOCKER-USER -o ployz -j PLOYZ-RETIRED
-A DOCKER-USER -i ployz-wg -o ployz -j ACCEPT
-A DOCKER-USER -j RETURN
";
        let mut moved = Vec::new();
        assert_eq!(table_section("filter", converged, &first, &mut moved), "");
        assert!(moved.is_empty());
    }

    /// Runs `test` as root in a fresh network namespace with
    /// `PLOYZ_TEARDOWN_CHILD` set, then lists each of `tables` there for both
    /// families.
    fn in_namespace(test: &str, tables: &[&str]) -> Vec<String> {
        let short = test.rsplit("::").next().unwrap().get(..8).unwrap();
        let namespace = format!("ployz-{short}-{}", std::process::id());
        let sudo = |args: &[&str]| Command::new("sudo").arg("-n").args(args).output().unwrap();
        assert!(sudo(&["ip", "netns", "add", &namespace]).status.success());
        let exe = std::env::current_exe().unwrap();
        let child = sudo(&[
            "ip",
            "netns",
            "exec",
            &namespace,
            "env",
            "PLOYZ_TEARDOWN_CHILD=1",
            exe.to_str().unwrap(),
            "--ignored",
            "--exact",
            test,
        ]);
        let left: Vec<_> = ["iptables", "ip6tables"]
            .into_iter()
            .flat_map(|program| tables.iter().map(move |table| (program, *table)))
            .map(|(program, table)| {
                sudo(&[
                    "ip", "netns", "exec", &namespace, program, "-t", table, "-S",
                ])
            })
            .collect();
        sudo(&["ip", "netns", "del", &namespace]);
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        left.into_iter()
            .map(|listing| {
                assert!(
                    listing.status.success(),
                    "{}",
                    String::from_utf8_lossy(&listing.stderr)
                );
                String::from_utf8(listing.stdout).unwrap()
            })
            .collect()
    }

    fn in_child() -> bool {
        std::env::var_os("PLOYZ_TEARDOWN_CHILD").is_some()
    }

    fn docker_user_chain_forwarded() {
        for program in ["iptables", "ip6tables"] {
            xtables(program, &["-N", "DOCKER-USER"]).unwrap();
            xtables(program, &["-I", "FORWARD", "1", "-j", "DOCKER-USER"]).unwrap();
        }
    }

    /// An earlier daemon's loose rules sit alongside this daemon's chain.
    #[test]
    #[ignore = "needs root and ip netns"]
    fn teardown_removes_the_chain_and_loose_rules_from_earlier_daemons() {
        if in_child() {
            for rule in loose_build_forwarding() {
                let mut insert = vec!["-t", "mangle", "-I", "FORWARD", "1"];
                insert.extend(rule.split(' '));
                xtables("iptables", &insert).unwrap();
            }
            for (program, rules) in [
                ("iptables", ipv4_build_forwarding()),
                ("ip6tables", ipv6_build_forwarding()),
            ] {
                let listing = Listing::read(program).unwrap();
                restore(
                    program,
                    &build_forward_document(&listing, &rules, &mut Vec::new()).unwrap(),
                )
                .unwrap();
            }
            for (program, rules) in [
                ("iptables", ipv4_tunnel_forwarding()),
                ("ip6tables", ipv6_tunnel_forwarding()),
            ] {
                let listing = Listing::read(program).unwrap();
                restore(
                    program,
                    &tunnel_forward_document(&listing, &rules, &mut Vec::new()).unwrap(),
                )
                .unwrap();
            }
            remove_firewall_rules("10.210.1.0/24".parse().unwrap()).unwrap();
            return;
        }
        for rules in in_namespace(
            "network::firewall::tests::teardown_removes_the_chain_and_loose_rules_from_earlier_daemons",
            &["mangle"],
        ) {
            assert!(
                rules.lines().all(|line| line.starts_with("-P ")),
                "a rule survived teardown:\n{rules}"
            );
        }
    }

    /// The periodic re-apply finds every hook where the install put it, the build
    /// bridges' and the tunnel's in mangle FORWARD included, so it moves none and
    /// writes nothing, until another tool changes a chain the firewall owns.
    #[test]
    #[ignore = "needs root and ip netns"]
    fn reapplying_an_untouched_firewall_moves_nothing() {
        if in_child() {
            docker_user_chain_forwarded();
            let installed = apply_firewall_rules(
                "10.210.1.0/24".parse().unwrap(),
                ManagementAddress("fdcc::1".parse().unwrap()),
                BridgeFence::IfAvailable,
                &Retired::off(),
            )
            .unwrap();
            for _ in 0..2 {
                let restored = installed.reapply(&Retired::off()).unwrap().unwrap();
                assert_eq!(restored.displaced, Vec::<String>::new());
                assert!(!restored.wrote, "an untouched firewall was written again");
            }
            for program in ["iptables", "ip6tables"] {
                xtables(program, &["-A", INPUT_CHAIN, "-j", "ACCEPT"]).unwrap();
                assert!(installed.reapply(&Retired::off()).unwrap().unwrap().wrote);
                let listing = xtables(program, &["-S", INPUT_CHAIN]).unwrap().stdout;
                assert!(
                    !String::from_utf8(listing)
                        .unwrap()
                        .contains(&format!("-A {INPUT_CHAIN} -j ACCEPT")),
                    "{program} kept a rule another tool added to the firewall's chain"
                );
            }
            return;
        }
        in_namespace(
            "network::firewall::tests::reapplying_an_untouched_firewall_moves_nothing",
            &["mangle"],
        );
    }

    #[test]
    #[ignore = "needs root and ip netns"]
    fn the_reset_fence_survives_reapplies_and_restarts_but_never_a_held_address() {
        if in_child() {
            let listing = |chain: &str| {
                String::from_utf8(xtables("iptables", &["-S", chain]).unwrap().stdout).unwrap()
            };
            let fenced =
                |address: &str| listing(RETIRED_CHAIN).contains(&format!("-d {address}/32"));
            let runtime = tokio::runtime::Runtime::new().unwrap();
            xtables("iptables", &["-N", "DOCKER-USER"]).unwrap();
            xtables("iptables", &["-A", "FORWARD", "-j", "DOCKER-USER"]).unwrap();
            let retired = std::sync::Arc::new(Retired::kernel());
            retired.rebuild(Some(&BTreeSet::new())).unwrap();
            let installed = apply_firewall_rules(
                "10.210.1.0/24".parse().unwrap(),
                ManagementAddress("fdcc::1".parse().unwrap()),
                BridgeFence::IfAvailable,
                &retired,
            )
            .unwrap();
            let armed: Ipv4Addr = "10.210.1.9".parse().unwrap();
            runtime
                .block_on(retired.arm(BTreeSet::from([armed])))
                .unwrap();
            xtables("iptables", &["-I", "DOCKER-USER", "1", "-j", "RETURN"]).unwrap();
            installed.reapply(&retired).unwrap().unwrap();
            let first = format!("-A DOCKER-USER {}", retired_hook().rule);
            assert_eq!(
                listing("DOCKER-USER")
                    .lines()
                    .find(|line| line.starts_with("-A ")),
                Some(first.as_str())
            );
            assert!(fenced("10.210.1.9"));
            for flush in [
                ["-F", "DOCKER-USER"],
                ["-F", RETIRED_CHAIN],
                ["-X", RETIRED_CHAIN],
            ] {
                xtables("iptables", &flush).unwrap();
            }
            installed.reapply(&retired).unwrap().unwrap();
            assert!(fenced("10.210.1.9"));
            let restarted = Retired::kernel();
            restarted.rebuild(Some(&BTreeSet::new())).unwrap();
            assert_eq!(*restarted.fenced(), BTreeSet::from([armed]));
            restarted.rebuild(Some(&BTreeSet::from([armed]))).unwrap();
            assert!(restarted.fenced().is_empty());
            assert!(!fenced("10.210.1.9"));
            return;
        }
        in_namespace(
            "network::firewall::tests::the_reset_fence_survives_reapplies_and_restarts_but_never_a_held_address",
            &["filter"],
        );
    }

    /// A fence armed after the last pass is put back when another tool flushes only
    /// the fence chain, with every hook still in place.
    #[test]
    #[ignore = "needs root and ip netns"]
    fn a_fence_armed_since_the_last_pass_survives_a_flush_of_its_chain() {
        if in_child() {
            xtables("iptables", &["-N", "DOCKER-USER"]).unwrap();
            xtables("iptables", &["-A", "FORWARD", "-j", "DOCKER-USER"]).unwrap();
            let retired = std::sync::Arc::new(Retired::kernel());
            retired.rebuild(Some(&BTreeSet::new())).unwrap();
            let installed = apply_firewall_rules(
                "10.210.1.0/24".parse().unwrap(),
                ManagementAddress("fdcc::1".parse().unwrap()),
                BridgeFence::IfAvailable,
                &retired,
            )
            .unwrap();
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(retired.arm(BTreeSet::from(["10.210.1.9".parse().unwrap()])))
                .unwrap();
            xtables("iptables", &["-F", RETIRED_CHAIN]).unwrap();
            installed.reapply(&retired).unwrap().unwrap();
            let listing = xtables("iptables", &["-S", RETIRED_CHAIN]).unwrap().stdout;
            assert!(
                String::from_utf8(listing)
                    .unwrap()
                    .contains("-d 10.210.1.9/32"),
                "the flushed fence stayed empty"
            );
            return;
        }
        in_namespace(
            "network::firewall::tests::a_fence_armed_since_the_last_pass_survives_a_flush_of_its_chain",
            &["filter"],
        );
    }

    #[test]
    #[ignore = "needs root and ip netns"]
    fn a_release_without_the_reset_fence_loses_it_until_one_with_it_starts() {
        if in_child() {
            let hooked = || {
                let listing = xtables("iptables", &["-S", "DOCKER-USER"]).unwrap().stdout;
                String::from_utf8(listing)
                    .unwrap()
                    .contains(&format!("-A DOCKER-USER {}", retired_hook().rule))
            };
            let chained = || command_succeeds("iptables", &["-S", RETIRED_CHAIN]);
            let running = |capabilities: &[&str]| ContractDescription {
                machine_id: ployz_core::MachineId::random(),
                protocol_major: ployz_core::PROTOCOL_MAJOR,
                daemon_version: "1.2.3".into(),
                capabilities: capabilities
                    .iter()
                    .map(|name| ployz_core::CapabilityName::parse(*name).unwrap())
                    .collect(),
                sealing: None,
                attest: None,
            };
            let install = |retired: &Retired| {
                apply_firewall_rules(
                    "10.210.1.0/24".parse().unwrap(),
                    ManagementAddress("fdcc::1".parse().unwrap()),
                    BridgeFence::IfAvailable,
                    retired,
                )
                .unwrap()
            };
            xtables("iptables", &["-N", "DOCKER-USER"]).unwrap();
            xtables("iptables", &["-A", "FORWARD", "-j", "DOCKER-USER"]).unwrap();
            let retired = std::sync::Arc::new(Retired::kernel());
            retired.rebuild(Some(&BTreeSet::new())).unwrap();
            install(&retired);
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(retired.arm(BTreeSet::from(["10.210.1.9".parse().unwrap()])))
                .unwrap();

            remove_unknown_retired(&running(&[RETIRED_FENCE_CAPABILITY])).unwrap();
            assert!(hooked() && chained());
            remove_unknown_retired(&running(&[])).unwrap();
            assert!(!hooked() && !chained());

            let started = Retired::kernel();
            started.rebuild(Some(&BTreeSet::new())).unwrap();
            install(&started);
            assert!(hooked() && chained());
            return;
        }
        in_namespace(
            "network::firewall::tests::a_release_without_the_reset_fence_loses_it_until_one_with_it_starts",
            &["filter"],
        );
    }

    /// A re-apply that was queued while reset removed the firewall runs last.
    #[test]
    #[ignore = "needs root and ip netns"]
    fn a_reapply_that_runs_after_teardown_puts_nothing_back() {
        if in_child() {
            docker_user_chain_forwarded();
            let subnet = "10.210.1.0/24".parse().unwrap();
            let installed = apply_firewall_rules(
                subnet,
                ManagementAddress("fdcc::1".parse().unwrap()),
                BridgeFence::IfAvailable,
                &Retired::off(),
            )
            .unwrap();
            remove_firewall_rules(subnet).unwrap();
            assert!(installed.reapply(&Retired::off()).unwrap().is_none());
            return;
        }
        let listings = in_namespace(
            "network::firewall::tests::a_reapply_that_runs_after_teardown_puts_nothing_back",
            &["filter", "nat", "mangle"],
        );
        for rules in listings {
            assert!(
                rules.lines().all(|line| line.starts_with("-P ")
                    || line == "-N DOCKER-USER"
                    || line == "-A FORWARD -j DOCKER-USER"),
                "a hook or chain survived teardown:\n{rules}"
            );
        }
    }
}
