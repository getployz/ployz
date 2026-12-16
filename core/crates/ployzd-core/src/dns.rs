//! Internal DNS port and answer projections.

pub const PORT: u16 = 53;

#[cfg(test)]
mod forward;
#[cfg(test)]
mod projection;
#[cfg(test)]
mod query;
#[cfg(test)]
mod tests;
