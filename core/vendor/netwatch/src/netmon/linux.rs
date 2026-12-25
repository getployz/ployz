use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

use libc::{
    RTNLGRP_IPV4_IFADDR, RTNLGRP_IPV4_ROUTE, RTNLGRP_IPV4_RULE, RTNLGRP_IPV6_IFADDR,
    RTNLGRP_IPV6_ROUTE, RTNLGRP_IPV6_RULE, RTNLGRP_LINK,
};
use n0_error::stack_error;
use n0_future::{
    Stream, StreamExt,
    task::AbortOnDropHandle,
    time::{self, Duration},
};
use netlink_packet_core::{NetlinkMessage, NetlinkPayload};
use netlink_packet_route::{
    AddressFamily, RouteNetlinkMessage, address,
    link::{InfoKind, InfoPortKind, LinkAttribute, LinkInfo, LinkMessage},
    route,
};
use netlink_sys::{AsyncSocket, SocketAddr};
use tokio::sync::mpsc;
use tracing::{trace, warn};

use super::actor::NetworkMessage;
use crate::ip::is_link_local;

#[derive(Debug)]
pub(super) struct RouteMonitor {
    _handle: AbortOnDropHandle<()>,
}

#[stack_error(derive, add_meta, from_sources, std_sources)]
#[non_exhaustive]
pub enum Error {
    #[error("IO")]
    Io { source: std::io::Error },
}

const fn nl_mgrp(group: u32) -> u32 {
    if group > 31 {
        panic!("use netlink_sys::Socket::add_membership() for this group");
    }
    if group == 0 { 0 } else { 1 << (group - 1) }
}
macro_rules! get_nla {
    ($msg:expr, $nla:path) => {
        $msg.attributes.iter().find_map(|nla| match nla {
            $nla(n) => Some(n),
            _ => None,
        })
    };
}

#[allow(clippy::type_complexity)]
fn setup_netlink() -> std::io::Result<(
    AbortOnDropHandle<()>,
    impl Stream<Item = (NetlinkMessage<RouteNetlinkMessage>, SocketAddr)>,
)> {
    use netlink_sys::protocols::NETLINK_ROUTE;

    let (mut conn, _handle, messages) =
        netlink_proto::new_connection::<RouteNetlinkMessage>(NETLINK_ROUTE)?;

    let groups = nl_mgrp(RTNLGRP_IPV4_IFADDR)
        | nl_mgrp(RTNLGRP_IPV6_IFADDR)
        | nl_mgrp(RTNLGRP_IPV4_ROUTE)
        | nl_mgrp(RTNLGRP_IPV6_ROUTE)
        | nl_mgrp(RTNLGRP_IPV4_RULE)
        | nl_mgrp(RTNLGRP_IPV6_RULE)
        | nl_mgrp(RTNLGRP_LINK);

    let addr = SocketAddr::new(0, groups);
    conn.socket_mut().socket_mut().bind(&addr)?;

    let conn_handle = AbortOnDropHandle::new(tokio::task::spawn(conn));

    Ok((conn_handle, messages))
}

/// Whether a link message shows a veth attached to a bridge, as the host end of each
/// container's veth pair is. An uplink on a bridge is seldom a veth.
fn is_container_port(link: &LinkMessage) -> bool {
    link.attributes.iter().any(|attribute| {
        matches!(attribute, LinkAttribute::LinkInfo(infos)
            if infos.contains(&LinkInfo::Kind(InfoKind::Veth))
                && infos.contains(&LinkInfo::PortKind(InfoPortKind::Bridge)))
    })
}

/// Returns `true` if the connection was lost (should reconnect),
/// `false` if the sender is gone (should shut down).
async fn process_messages(
    sender: &mpsc::Sender<NetworkMessage>,
    messages: &mut (impl Stream<Item = (NetlinkMessage<RouteNetlinkMessage>, SocketAddr)> + Unpin),
) -> bool {
    let mut addr_cache: HashMap<u32, HashSet<IpAddr>> = HashMap::new();
    // Ports whose own link-local address coming or going is no network change. An interface
    // enters only on a link message that says it is such a port, and not while it has a
    // link-local address already reported. One missing here only costs a needless change.
    let mut container_ports: HashSet<u32> = HashSet::new();

    // Anything may have changed before this socket was listening.
    if sender.send(NetworkMessage::Change).await.is_err() {
        return false;
    }

    while let Some((message, _)) = messages.next().await {
        match message.payload {
            NetlinkPayload::Error(err) => {
                warn!("error reading netlink payload: {:?}", err);
            }
            NetlinkPayload::Done(_) => {
                trace!("done received, reconnecting");
                return true;
            }
            NetlinkPayload::Overrun(_) => {
                // The kernel says so ahead of older messages still queued, and may drop more
                // until they are read, so start again on a new socket.
                return true;
            }
            NetlinkPayload::InnerMessage(msg) => match msg {
                RouteNetlinkMessage::NewAddress(msg) => {
                    trace!("NEWADDR: {:?}", msg);
                    let addrs = addr_cache.entry(msg.header.index).or_default();
                    if let Some(addr) = get_nla!(msg, address::AddressAttribute::Address) {
                        if addrs.contains(addr) {
                            continue;
                        } else {
                            addrs.insert(*addr);
                            if is_link_local(*addr) && container_ports.contains(&msg.header.index) {
                                continue;
                            }
                            if sender.send(NetworkMessage::Change).await.is_err() {
                                return false;
                            }
                        }
                    }
                }
                RouteNetlinkMessage::DelAddress(msg) => {
                    trace!("DELADDR: {:?}", msg);
                    let addrs = addr_cache.entry(msg.header.index).or_default();
                    if let Some(addr) = get_nla!(msg, address::AddressAttribute::Address) {
                        addrs.remove(addr);
                        if is_link_local(*addr) && container_ports.contains(&msg.header.index) {
                            continue;
                        }
                    }
                    if sender.send(NetworkMessage::Change).await.is_err() {
                        return false;
                    }
                }
                RouteNetlinkMessage::NewRoute(msg) | RouteNetlinkMessage::DelRoute(msg) => {
                    trace!("ROUTE:: {:?}", msg);

                    let table = get_nla!(msg, route::RouteAttribute::Table)
                        .copied()
                        .unwrap_or_default();
                    if let Some(dst) = get_nla!(msg, route::RouteAttribute::Destination) {
                        match dst {
                            route::RouteAddress::Inet(addr)
                                if (table == 255 || table == 254)
                                    && (addr.is_multicast()
                                        || is_link_local(IpAddr::V4(*addr))) =>
                            {
                                continue;
                            }
                            route::RouteAddress::Inet6(addr)
                                if (table == 255 || table == 254)
                                    && (addr.is_multicast()
                                        || is_link_local(IpAddr::V6(*addr))) =>
                            {
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if sender.send(NetworkMessage::Change).await.is_err() {
                        return false;
                    }
                }
                RouteNetlinkMessage::NewRule(msg) => {
                    trace!("NEWRULE: {:?}", msg);
                    if sender.send(NetworkMessage::Change).await.is_err() {
                        return false;
                    }
                }
                RouteNetlinkMessage::DelRule(msg) => {
                    trace!("DELRULE: {:?}", msg);
                    if sender.send(NetworkMessage::Change).await.is_err() {
                        return false;
                    }
                }
                // A bridge also reports on its ports, in its own address family, without saying
                // that they are ports.
                RouteNetlinkMessage::NewLink(msg)
                    if msg.header.interface_family == AddressFamily::Unspec =>
                {
                    trace!("NEWLINK: {:?}", msg);
                    let index = msg.header.index;
                    let has_link_local = addr_cache
                        .get(&index)
                        .is_some_and(|addrs| addrs.iter().any(|addr| is_link_local(*addr)));
                    if is_container_port(&msg) {
                        if !has_link_local {
                            container_ports.insert(index);
                        }
                    } else if container_ports.remove(&index) && has_link_local {
                        // It left the bridge with an address that was not reported.
                        if sender.send(NetworkMessage::Change).await.is_err() {
                            return false;
                        }
                    }
                }
                RouteNetlinkMessage::DelLink(msg)
                    if msg.header.interface_family == AddressFamily::Unspec =>
                {
                    trace!("DELLINK: {:?}", msg);
                    container_ports.remove(&msg.header.index);
                    addr_cache.remove(&msg.header.index);
                }
                msg => {
                    trace!("unhandled: {:?}", msg);
                }
            },
            _ => {}
        }
    }

    // Stream ended — connection lost
    true
}

impl RouteMonitor {
    pub(super) fn new(sender: mpsc::Sender<NetworkMessage>) -> Result<Self, Error> {
        let handle = tokio::task::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            const MAX_BACKOFF: Duration = Duration::from_secs(30);

            loop {
                match setup_netlink() {
                    Ok((_conn_handle, mut messages)) => {
                        backoff = Duration::from_secs(1);
                        let should_reconnect = process_messages(&sender, &mut messages).await;
                        // _conn_handle dropped here, aborting the connection task
                        if !should_reconnect {
                            break;
                        }
                        warn!("netlink connection lost, reconnecting");
                    }
                    Err(err) => {
                        warn!("failed to setup netlink: {:?}", err);
                    }
                }
                time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        });

        Ok(RouteMonitor {
            _handle: AbortOnDropHandle::new(handle),
        })
    }
}

#[cfg(test)]
mod tests {
    use n0_future::stream;
    use netlink_packet_core::NetlinkHeader;

    use super::*;

    const VETH: &[LinkInfo] = &[LinkInfo::Kind(InfoKind::Veth)];
    const PORT: &[LinkInfo] = &[
        LinkInfo::Kind(InfoKind::Veth),
        LinkInfo::PortKind(InfoPortKind::Bridge),
    ];
    const NIC_PORT: &[LinkInfo] = &[LinkInfo::PortKind(InfoPortKind::Bridge)];

    type Payload = NetlinkPayload<RouteNetlinkMessage>;

    fn link_message(index: u32, info: &[LinkInfo], family: AddressFamily) -> LinkMessage {
        let mut link = LinkMessage::default();
        link.header.index = index;
        link.header.interface_family = family;
        link.attributes = vec![LinkAttribute::LinkInfo(info.to_vec())];
        link
    }

    fn link(index: u32, info: &[LinkInfo]) -> Payload {
        let link = link_message(index, info, AddressFamily::Unspec);
        NetlinkPayload::InnerMessage(RouteNetlinkMessage::NewLink(link))
    }

    fn gone(index: u32) -> Payload {
        let link = link_message(index, VETH, AddressFamily::Unspec);
        NetlinkPayload::InnerMessage(RouteNetlinkMessage::DelLink(link))
    }

    /// What a bridge says of its own port, both while it is one and as it leaves.
    fn from_bridge(index: u32) -> [Payload; 2] {
        let link = link_message(index, VETH, AddressFamily::Bridge);
        [
            RouteNetlinkMessage::NewLink(link.clone()),
            RouteNetlinkMessage::DelLink(link),
        ]
        .map(NetlinkPayload::InnerMessage)
    }

    fn address(index: u32, addr: &str) -> address::AddressMessage {
        let mut message = address::AddressMessage::default();
        message.header.index = index;
        message.attributes = vec![address::AddressAttribute::Address(addr.parse().unwrap())];
        message
    }

    fn add(index: u32, addr: &str) -> Payload {
        NetlinkPayload::InnerMessage(RouteNetlinkMessage::NewAddress(address(index, addr)))
    }

    fn del(index: u32, addr: &str) -> Payload {
        NetlinkPayload::InnerMessage(RouteNetlinkMessage::DelAddress(address(index, addr)))
    }

    async fn changes(messages: Vec<Payload>) -> usize {
        let (sender, mut changes) = mpsc::channel(messages.len() + 1);
        let mut messages = stream::iter(messages.into_iter().map(|payload| {
            let message = NetlinkMessage::new(NetlinkHeader::default(), payload);
            (message, SocketAddr::new(0, 0))
        }));
        assert!(process_messages(&sender, &mut messages).await);
        drop(sender);
        let mut count = 0;
        while changes.recv().await.is_some() {
            count += 1;
        }
        count
    }

    #[tokio::test]
    async fn only_a_container_ports_own_link_local_address_is_no_change() {
        let [bridge_new, bridge_del] = from_bridge(7);
        let cases = [
            (
                "container starts and stops",
                0,
                vec![
                    link(7, VETH),
                    link(7, PORT),
                    bridge_new,
                    add(7, "fe80::7"),
                    link(7, PORT),
                    del(7, "fe80::7"),
                    link(7, VETH),
                    gone(7),
                ],
            ),
            (
                "container older than the monitor stops, with two addresses",
                0,
                vec![link(7, PORT), del(7, "fe80::7"), del(7, "fe80::8"), gone(7)],
            ),
            (
                "no link message arrived for the port",
                2,
                vec![add(7, "fe80::7"), del(7, "fe80::7")],
            ),
            (
                "port leaves its bridge with its address, then is deleted",
                2,
                vec![
                    link(7, PORT),
                    add(7, "fe80::7"),
                    bridge_del,
                    link(7, VETH),
                    del(7, "fe80::7"),
                    gone(7),
                ],
            ),
            (
                "uplink with a reported address joins a bridge, then loses it",
                2,
                vec![
                    add(7, "169.254.0.7"),
                    link(7, PORT),
                    link(7, PORT),
                    del(7, "169.254.0.7"),
                ],
            ),
            (
                "uplink older than the monitor joins a bridge, then loses its address",
                1,
                vec![link(2, NIC_PORT), del(2, "fe80::2")],
            ),
            (
                "a deleted port's index is reused",
                1,
                vec![link(7, PORT), gone(7), add(7, "fe80::7")],
            ),
            (
                "a deleted interface's index and address are reused",
                2,
                vec![add(7, "fe80::7"), gone(7), add(7, "fe80::7")],
            ),
            (
                "uplink with only a link-local address comes and goes",
                2,
                vec![link(2, VETH), add(2, "fe80::2"), del(2, "fe80::2"), gone(2)],
            ),
            (
                "port gets and loses a global address",
                2,
                vec![link(7, PORT), add(7, "2001:db8::7"), del(7, "2001:db8::7")],
            ),
            (
                "messages were lost ahead of ones already queued",
                0,
                vec![
                    NetlinkPayload::Overrun(Vec::new()),
                    link(7, PORT),
                    add(7, "2001:db8::7"),
                ],
            ),
        ];
        const NEW_SOCKET: usize = 1;
        for (case, expected, messages) in cases {
            assert_eq!(changes(messages).await, NEW_SOCKET + expected, "{case}");
        }
    }
}
