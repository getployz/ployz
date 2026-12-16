//! Fixed network ports owned by Ployz.

pub const MACHINE_API_PORT: u16 = 7569;
/// Fixed TCP port for direct image transfer between Machines.
pub const UNREGISTRY_PORT: u16 = 7572;
/// Fixed UDP port for the iroh management transport.
pub const MANAGEMENT_PORT: u16 = 7573;
/// Fixed TCP port a writer Machine streams Volume snapshots from.
pub const VOLUME_SEND_PORT: u16 = 7574;
/// UDP port for pinned Waypost introductions and private owner links.
pub const WAYPOST_PORT: u16 = 7575;
/// Fixed UDP port for the WireGuard mesh.
pub const WIREGUARD_PORT: u16 = 51820;
