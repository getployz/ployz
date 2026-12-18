//! Rows of the kernel's `/proc/<pid>/net/{tcp,tcp6,udp,udp6}` tables.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub(crate) struct Socket<'table> {
    pub(crate) local: &'table str,
    pub(crate) port: u16,
    pub(crate) remote: &'table str,
    pub(crate) remote_port: u16,
    pub(crate) state: &'table str,
}

pub(crate) fn sockets(table: &str) -> impl Iterator<Item = Socket<'_>> {
    table.lines().skip(1).filter_map(|row| {
        let mut columns = row.split_whitespace().skip(1);
        let (local, remote, state) = (columns.next()?, columns.next()?, columns.next()?);
        let (local, port) = local.rsplit_once(':')?;
        let (remote, remote_port) = remote.rsplit_once(':')?;
        Some(Socket {
            local,
            port: u16::from_str_radix(port, 16).ok()?,
            remote,
            remote_port: u16::from_str_radix(remote_port, 16).ok()?,
            state,
        })
    })
}

/// `address` as the kernel prints it: each 32-bit word of the address in host order.
pub(crate) fn address(address: &str) -> Option<IpAddr> {
    let word = |at: usize| -> Option<[u8; 4]> {
        let word = u32::from_str_radix(address.get(at * 8..at * 8 + 8)?, 16).ok()?;
        Some(word.to_ne_bytes())
    };
    match address.len() {
        8 => Some(Ipv4Addr::from(word(0)?).into()),
        32 => {
            let mut bytes = [0; 16];
            for (at, chunk) in bytes.chunks_exact_mut(4).enumerate() {
                chunk.copy_from_slice(&word(at)?);
            }
            Some(Ipv6Addr::from(bytes).into())
        }
        _ => None,
    }
}

/// Whether `address` is 127.0.0.0/8, `::1` or `::ffff:127.x.x.x`. An address that does
/// not parse is not loopback.
pub(crate) fn is_loopback(address: &str) -> bool {
    self::address(address).is_some_and(|ip| ip.to_canonical().is_loopback())
}
