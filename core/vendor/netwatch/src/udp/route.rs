//! Linux route checks for iroh's direct QUIC paths.
use std::{io, net::IpAddr};

use netlink_packet_core::{DefaultNla, NLM_F_REQUEST, NetlinkMessage, NetlinkPayload};
use netlink_packet_route::{
    AddressFamily, RouteNetlinkMessage,
    route::{RouteAttribute, RouteFlags, RouteMessage},
};
use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_ROUTE};
use noq_udp::Transmit;
use tokio::net::UdpSocket;

pub(super) fn allowed(socket: &UdpSocket, tx: &Transmit<'_>) -> bool {
    let dst = tx.destination.ip().to_canonical();
    let private = match dst {
        IpAddr::V4(ip) => {
            ip.is_private() || ip.is_link_local() || matches!(ip.octets(), [100, 64..=127, _, _])
        }
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    !private || matches!(specific_route(socket, tx, dst), Ok(true))
}

fn specific_route(socket: &UdpSocket, tx: &Transmit<'_>, dst: IpAddr) -> io::Result<bool> {
    let local = socket.local_addr()?;
    let src = tx.src_ip.unwrap_or(local.ip()).to_canonical();
    let mut route = RouteMessage::default();
    let (family, bits) = match dst {
        IpAddr::V4(_) => (AddressFamily::Inet, 32),
        IpAddr::V6(_) => (AddressFamily::Inet6, 128),
    };
    route.header.address_family = family;
    route.header.destination_prefix_length = bits;
    // Without FIB_MATCH even a default route looks like a host route.
    route.header.flags = RouteFlags::FibMatch;
    route
        .attributes
        .push(RouteAttribute::Destination(dst.into()));
    if !src.is_unspecified() {
        route.header.source_prefix_length = bits;
        route.attributes.push(RouteAttribute::Source(src.into()));
    }
    // Include UDP policy routing selectors (linux/rtnetlink.h). The route
    // crate does not yet expose RTA_IP_PROTO, RTA_SPORT and RTA_DPORT.
    for (kind, value) in [
        (27, vec![libc::IPPROTO_UDP as u8]),
        (28, local.port().to_be_bytes().to_vec()),
        (29, tx.destination.port().to_be_bytes().to_vec()),
    ] {
        route
            .attributes
            .push(RouteAttribute::Other(DefaultNla::new(kind, value)));
    }

    let mut request = NetlinkMessage::from(RouteNetlinkMessage::GetRoute(route));
    request.header.flags = NLM_F_REQUEST;
    request.finalize();
    let mut buf = [0; 4096];
    let len = request.buffer_len();
    request.serialize(&mut buf[..len]);

    // The kernel answers GETROUTE inline. Never wait on a Tokio worker or
    // reuse a previous positive answer after a VPN route disappears.
    let nl = Socket::new(NETLINK_ROUTE)?;
    nl.send_to(&buf[..len], &SocketAddr::new(0, 0), libc::MSG_DONTWAIT)?;
    let (len, peer) = nl.recv_from(&mut &mut buf[..], libc::MSG_DONTWAIT)?;
    if peer.port_number() != 0 {
        return Ok(false);
    }
    let Ok(reply) = NetlinkMessage::<RouteNetlinkMessage>::deserialize(&buf[..len]) else {
        return Ok(false);
    };
    Ok(
        matches!(reply.payload, NetlinkPayload::InnerMessage(RouteNetlinkMessage::NewRoute(route))
        if route.header.destination_prefix_length > 0),
    )
}
