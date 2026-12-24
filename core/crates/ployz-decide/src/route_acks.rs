use std::collections::BTreeMap;

use ployz_core::{MachineId, MachineName};

/// The proxies a route change waits on, from one read of the Machine list. Every listed
/// Machine answers for its own proxy, a disabled one with a DNS-only answer: none is exempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ackers {
    Known(BTreeMap<MachineId, MachineName>),
    Incomplete {
        named: BTreeMap<MachineId, MachineName>,
        unnamed: Vec<MachineId>,
    },
    Unread,
}

impl Ackers {
    /// Only a full, non-empty list lets a wait finish.
    #[must_use]
    pub fn complete(&self) -> bool {
        matches!(self, Self::Known(machines) if !machines.is_empty())
    }

    /// Every Machine whose proxy must answer, named or not.
    pub fn listed(&self) -> impl Iterator<Item = MachineId> + '_ {
        let (named, unnamed) = match self {
            Self::Known(named) => (Some(named), None),
            Self::Incomplete { named, unnamed } => (Some(named), Some(unnamed)),
            Self::Unread => (None, None),
        };
        named
            .into_iter()
            .flat_map(BTreeMap::keys)
            .chain(unnamed.into_iter().flatten())
            .copied()
    }

    /// [`Self::unacked`] for one old copy's Out beside a new copy: the proxies that hold it
    /// back. One on a Server in `silent`, which answers nothing, holds back none when both
    /// copies are on one Machine, `beside`. That proxy hears the Out and the new copy in one
    /// scan of that Machine, so it never has neither, and the old copy keeps running for it
    /// until then. Its own Machine's proxy answers, so one proxy at least has confirmed.
    pub fn holding_back(
        &self,
        acked: impl Fn(&MachineId) -> bool,
        beside: bool,
        silent: &[MachineName],
    ) -> Vec<String> {
        let mut unacked = self.unacked(acked);
        if beside {
            unacked.retain(|proxy| !silent.iter().any(|name| name.as_str() == proxy));
        }
        unacked
    }

    /// Each listed proxy `acked` doesn't accept, by name. An unread list is never empty here.
    pub fn unacked(&self, acked: impl Fn(&MachineId) -> bool) -> Vec<String> {
        let unacked_names = |machines: &BTreeMap<MachineId, MachineName>| {
            machines
                .iter()
                .filter(|(machine, _)| !acked(machine))
                .map(|(_, name)| name.to_string())
                .collect::<Vec<_>>()
        };
        match self {
            Self::Known(machines) => unacked_names(machines),
            Self::Incomplete { named, unnamed } => {
                let mut unacked = unacked_names(named);
                unacked.extend(
                    unnamed
                        .iter()
                        .filter(|machine| !acked(machine))
                        .map(|machine| machine.as_str().to_owned()),
                );
                unacked
            }
            Self::Unread => vec!["unknown, the Machine list was never read".to_owned()],
        }
    }
}
