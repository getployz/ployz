//! Which ployz bridge addresses answer a new TCP connection with a reset. A Container's
//! address is fenced from before Docker removes it until the allocator hands it out again,
//! so a proxy still dialing a removed copy fails at once and retries another. The fence only
//! speeds that failure up: it never holds an address back from reuse.

use std::{collections::BTreeSet, net::Ipv4Addr};

/// What the fence holds after a Container holding `addresses` is armed, ahead of Docker's
/// remove. It is written even when nothing is new, since the chain may have lost a rule the
/// set still holds.
#[must_use]
pub fn arm(fenced: &BTreeSet<Ipv4Addr>, addresses: &BTreeSet<Ipv4Addr>) -> BTreeSet<Ipv4Addr> {
    fenced.union(addresses).copied().collect()
}

/// What the fence holds once `addresses` belong to a Container again, or `None` when it
/// fences none of them and nothing needs writing.
#[must_use]
pub fn clear(
    fenced: &BTreeSet<Ipv4Addr>,
    addresses: &BTreeSet<Ipv4Addr>,
) -> Option<BTreeSet<Ipv4Addr>> {
    (!fenced.is_disjoint(addresses)).then(|| fenced.difference(addresses).copied().collect())
}

/// How Docker's remove of an armed Container ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Remove {
    Removed,
    /// Docker had no such Container.
    Gone,
    /// The Container may still exist.
    Failed,
}

/// Whether the armed addresses are cleared after the remove: a Container that may still
/// exist is never left fenced.
#[must_use]
pub const fn disarms(remove: Remove) -> bool {
    matches!(remove, Remove::Failed)
}

/// The fence at daemon start: what the kernel's chain still names, less every address a
/// Container holds or is pinned to.
#[must_use]
pub fn rebuild(in_kernel: &BTreeSet<Ipv4Addr>, held: &BTreeSet<Ipv4Addr>) -> BTreeSet<Ipv4Addr> {
    in_kernel.difference(held).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(lasts: &[u8]) -> BTreeSet<Ipv4Addr> {
        lasts
            .iter()
            .map(|last| Ipv4Addr::new(10, 210, 3, *last))
            .collect()
    }

    #[test]
    fn an_address_is_fenced_from_its_removal_until_it_is_handed_out_again() {
        let fenced = arm(&addresses(&[4]), &addresses(&[9]));
        assert_eq!(fenced, addresses(&[4, 9]));
        assert_eq!(clear(&fenced, &addresses(&[7])), None);
        assert_eq!(clear(&fenced, &addresses(&[9])), Some(addresses(&[4])));
    }

    #[test]
    fn a_container_that_may_still_exist_is_never_left_fenced() {
        assert!(disarms(Remove::Failed));
        assert!(!disarms(Remove::Removed));
        assert!(!disarms(Remove::Gone));
        assert_eq!(
            rebuild(&addresses(&[4, 9, 12]), &addresses(&[9, 30])),
            addresses(&[4, 12])
        );
    }
}
