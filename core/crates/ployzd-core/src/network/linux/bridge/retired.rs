use std::{
    collections::BTreeSet,
    io,
    net::Ipv4Addr,
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use ployz_decide::retired_fence;

use crate::network::{
    NetworkError,
    firewall::{rebuild_retired, write_retired},
};

pub struct Retired {
    fenced: Mutex<BTreeSet<Ipv4Addr>>,
    chain: Chain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Chain {
    Kernel,
    Unmanaged,
}

pub(crate) struct Fenced<'a>(MutexGuard<'a, BTreeSet<Ipv4Addr>>);

impl Fenced<'_> {
    pub(crate) fn set(&mut self, fenced: BTreeSet<Ipv4Addr>) {
        *self.0 = fenced;
    }
}

impl Deref for Fenced<'_> {
    type Target = BTreeSet<Ipv4Addr>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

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
            chain: Chain::Unmanaged,
        }
    }

    pub(crate) fn fenced(&self) -> Fenced<'_> {
        Fenced(self.fenced.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn rebuild(&self, held: Option<&BTreeSet<Ipv4Addr>>) -> Result<(), NetworkError> {
        if self.chain == Chain::Unmanaged {
            return Ok(());
        }
        rebuild_retired(&mut self.fenced(), held)
    }

    pub(crate) async fn arm(
        self: &Arc<Self>,
        addresses: BTreeSet<Ipv4Addr>,
    ) -> Result<(), NetworkError> {
        if self.chain == Chain::Unmanaged || addresses.is_empty() {
            return Ok(());
        }
        self.blocking(move |retired| {
            let mut fenced = retired.fenced();
            match retired_fence::arm(&fenced, &addresses) {
                Some(armed) => write_retired(&mut fenced, armed),
                None => Ok(()),
            }
        })
        .await
    }

    pub(crate) async fn disarm(
        self: &Arc<Self>,
        addresses: BTreeSet<Ipv4Addr>,
    ) -> Result<(), NetworkError> {
        self.blocking(move |retired| retired.clear(&addresses))
            .await
    }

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
            write_retired(&mut fenced, cleared)?;
        }
        Ok(())
    }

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
