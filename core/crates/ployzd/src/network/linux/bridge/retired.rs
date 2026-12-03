//! The reset fence on the addresses of Containers this Server removed, as
//! [`ployz_decide::retired_fence`] decides it. The set lives in memory and in the kernel's
//! PLOYZ-RETIRED chain, which outlives a ployzd restart, so each start reads it back. A
//! reboot loses both, and a stale dial then times out as it would with no fence.
//!
//! Every change takes the set's lock first, then the firewall's writer, and holds the set
//! across its rewrite of the chain. The re-apply reads the set under the same lock, so it
//! never puts back an address being handed out.

use std::{
    collections::BTreeSet,
    io,
    net::Ipv4Addr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use ployz_decide::retired_fence;

use crate::network::{
    NetworkError,
    firewall::{rebuild_retired, write_retired},
};

/// The addresses PLOYZ-RETIRED fences, each written to the chain before it joins the set.
pub struct Retired {
    fenced: Mutex<BTreeSet<Ipv4Addr>>,
    chain: Chain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Chain {
    Kernel,
    /// Nothing is ever armed, so nothing is written: a Docker the daemon doesn't serve.
    Off,
}

/// An address [`Retired::hand_out`] cleared of the fence. A ployz endpoint is pinned only
/// at one (see [`super::address::pin`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HandedOut(Ipv4Addr);

impl HandedOut {
    pub(crate) fn address(self) -> Ipv4Addr {
        self.0
    }

    #[cfg(test)]
    pub(crate) fn unfenced(address: Ipv4Addr) -> Self {
        Self(address)
    }
}

impl Retired {
    pub(crate) fn kernel() -> Self {
        Self {
            fenced: Mutex::default(),
            chain: Chain::Kernel,
        }
    }

    #[must_use]
    pub fn off() -> Self {
        Self {
            fenced: Mutex::default(),
            chain: Chain::Off,
        }
    }

    /// The set, locked. Taken before the firewall's writer, never after it.
    pub(crate) fn fenced(&self) -> MutexGuard<'_, BTreeSet<Ipv4Addr>> {
        self.fenced.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// At daemon start, before any address is handed out: what the chain still fences, less
    /// `held`, every address a Container holds or is pinned to. With `held` unknown it
    /// fences nothing, so no Container is left behind a reset.
    pub(crate) fn rebuild(&self, held: Option<&BTreeSet<Ipv4Addr>>) -> Result<(), NetworkError> {
        if self.chain == Chain::Off {
            return Ok(());
        }
        let mut fenced = self.fenced();
        *fenced = rebuild_retired(held)?;
        Ok(())
    }

    /// Before Docker removes a Container holding `addresses`. An error leaves the set and the
    /// chain as they were, and the Container must stay.
    pub(crate) async fn arm(
        self: &Arc<Self>,
        addresses: BTreeSet<Ipv4Addr>,
    ) -> Result<(), NetworkError> {
        if self.chain == Chain::Off || addresses.is_empty() {
            return Ok(());
        }
        self.blocking(move |retired| {
            let mut fenced = retired.fenced();
            let armed = retired_fence::arm(&fenced, &addresses);
            write_retired(&armed)?;
            *fenced = armed;
            Ok(())
        })
        .await
    }

    /// Docker's remove failed, so the Container holding `addresses` may still be there.
    pub(crate) async fn disarm(
        self: &Arc<Self>,
        addresses: BTreeSet<Ipv4Addr>,
    ) -> Result<(), NetworkError> {
        self.blocking(move |retired| retired.clear(&addresses))
            .await
    }

    /// Under the allocator's lock, before `address` goes into an endpoint.
    pub(crate) async fn hand_out(
        self: &Arc<Self>,
        address: Ipv4Addr,
    ) -> Result<HandedOut, NetworkError> {
        self.blocking(move |retired| retired.clear(&BTreeSet::from([address])))
            .await?;
        Ok(HandedOut(address))
    }

    fn clear(&self, addresses: &BTreeSet<Ipv4Addr>) -> Result<(), NetworkError> {
        let mut fenced = self.fenced();
        if let Some(cleared) = retired_fence::clear(&fenced, addresses) {
            write_retired(&cleared)?;
            *fenced = cleared;
        }
        Ok(())
    }

    /// Off the runtime: the set's lock waits out a re-apply, and iptables its own lock.
    async fn blocking(
        self: &Arc<Self>,
        change: impl FnOnce(&Self) -> Result<(), NetworkError> + Send + 'static,
    ) -> Result<(), NetworkError> {
        let retired = Arc::clone(self);
        tokio::task::spawn_blocking(move || change(&retired))
            .await
            .map_err(|error| NetworkError::Io(io::Error::other(error)))?
    }
}
