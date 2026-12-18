use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{Asked, Routed};

mod serving;

pub use serving::{ProxyProof, ProxySeen, confirmed, proxy_proof};

/// What `ployzd` tells this module about an input to compare and to attribute.
pub trait Input {
    /// What names the Caddy that served the input.
    type Caddy: Eq;
    /// What Caddy's running config carries of the load that put it there.
    type Marker: Eq;

    /// Whether `other` serves what this does.
    fn serves_as(&self, other: &Self) -> bool;

    /// The newest local ingress container the input was applied to, `None` without one.
    fn caddy(&self) -> Option<&Self::Caddy>;

    fn marker(&self) -> &Self::Marker;
}

/// Whether the config file a restarted Caddy reads holds what its admin loaded.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CaddyFile {
    Current,
    /// `write_config` failed, so the file may hold an earlier config.
    Stale,
}

/// What the watcher last left Caddy serving, carried from one pass to the next.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CaddyLoad<I, A> {
    /// Nothing the watcher applied is known to be served.
    Unapplied,
    /// The Caddyfile was written without the admin from `input`, or from an earlier input
    /// that serves as it and differs only in the trace page's values. A starting Caddy may
    /// have read the file before the write, so this confirms nothing.
    Written { input: I },
    /// The admin of `input.caddy` loaded `input`, so Caddy serves `addresses`, and the files
    /// a restart reads hold it.
    Loaded { input: I, addresses: A },
    /// The admin of `input.caddy` loaded `input`, then `apply_caddy` failed, so the next pass
    /// applies it again.
    Served {
        input: I,
        addresses: A,
        file: CaddyFile,
    },
}

/// How a pass left Caddy, as [`CaddyLoad::after`] reads it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PassOutcome<I: Input, A> {
    /// [`CaddyLoad::skip`] held through the admin, so nothing was loaded.
    Cached {
        addresses: A,
    },
    /// Without the admin, the Caddyfile holds `input`.
    Written {
        input: I,
    },
    WriteFailed,
    /// The Caddyfile was written while a Caddy came up, which may serve the file it replaced.
    CaddyStarted,
    Unanswered,
    Loaded {
        input: I,
        addresses: A,
        applied: Applied,
        marker_after: Option<I::Marker>,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Through<'a, M> {
    Admin { live: Option<&'a M> },
    File { routes_bounded: bool },
}

impl<I: Input, A> PassOutcome<I, A> {
    #[must_use]
    pub fn through_admin(&self) -> bool {
        matches!(self, Self::Cached { .. } | Self::Loaded { .. })
    }

    /// The pass derives its input again: without a certificate the probe found Caddy
    /// refusing, or through the admin of a Caddy that started.
    #[must_use]
    pub fn derives_again(&self) -> bool {
        matches!(
            self,
            Self::CaddyStarted
                | Self::Loaded {
                    applied: Applied::BeforeServing(Probe::Refused),
                    ..
                }
        )
    }
}

/// What `apply_caddy` through the admin left Caddy serving.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Applied {
    Ok,
    MayHaveLanded,
    AfterServing(CaddyFile),
    BeforeServing(Probe),
}

/// What a probe left Caddy serving.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Probe {
    /// Caddy still serves the config it had.
    Unchanged,
    /// Caddy serves a probe config, though it refused no certificate.
    Reloaded,
    /// Caddy refused at least one certificate, now quarantined.
    Refused,
}

impl<I: Input, A> CaddyLoad<I, A> {
    #[must_use]
    pub fn skip(&self, input: &I, through: Through<'_, I::Marker>) -> bool {
        match (self, through) {
            (Self::Loaded { input: loaded, .. }, Through::Admin { live }) => {
                live == Some(loaded.marker()) && loaded.serves_as(input)
            }
            (Self::Written { input: written }, Through::File { routes_bounded }) => {
                routes_bounded && written.serves_as(input)
            }
            (Self::Loaded { .. }, Through::File { .. })
            | (Self::Written { .. }, Through::Admin { .. })
            | (Self::Unapplied | Self::Served { .. }, _) => false,
        }
    }

    #[must_use]
    pub fn after(self, pass: PassOutcome<I, A>) -> Self {
        match pass {
            PassOutcome::Cached { addresses } => match self {
                Self::Loaded { input, .. } => Self::Loaded { input, addresses },
                // `skip` holds through the admin only on a load.
                Self::Unapplied | Self::Written { .. } | Self::Served { .. } => self,
            },
            PassOutcome::Written { input } => Self::Written { input },
            PassOutcome::WriteFailed | PassOutcome::CaddyStarted => Self::Unapplied,
            PassOutcome::Unanswered => self,
            PassOutcome::Loaded {
                input,
                addresses,
                applied,
                marker_after,
            } => match applied {
                Applied::Ok => Self::Loaded { input, addresses },
                Applied::MayHaveLanded => Self::Unapplied,
                Applied::AfterServing(file) => Self::Served {
                    input,
                    addresses,
                    file,
                },
                Applied::BeforeServing(Probe::Unchanged) => self.refused_by(input.caddy()),
                Applied::BeforeServing(Probe::Reloaded | Probe::Refused) => Self::Unapplied,
            }
            .read_back(marker_after.as_ref()),
        }
    }

    /// A refused load leaves Caddy serving its last load, and a restart under the same id
    /// serves the Caddyfile, so the load stands only for the newest ingress container and
    /// while the file holds it. A new Caddy serves its Caddyfile, which may predate this
    /// watcher.
    #[must_use]
    pub fn refused_by(self, caddy: Option<&I::Caddy>) -> Self {
        let stands = match &self {
            Self::Loaded { input, .. }
            | Self::Served {
                input,
                file: CaddyFile::Current,
                ..
            } => input.caddy().is_some() && input.caddy() == caddy,
            Self::Written { .. } => true,
            Self::Unapplied
            | Self::Served {
                file: CaddyFile::Stale,
                ..
            } => false,
        };
        if stands { self } else { Self::Unapplied }
    }
}

impl<I: Input, A> CaddyLoad<I, A> {
    fn read_back(self, live: Option<&I::Marker>) -> Self {
        match &self {
            Self::Loaded { input, .. } | Self::Served { input, .. }
                if Some(input.marker()) != live =>
            {
                Self::Unapplied
            }
            Self::Unapplied | Self::Written { .. } | Self::Loaded { .. } | Self::Served { .. } => {
                self
            }
        }
    }
}

impl<I, A: Clone + Default> CaddyLoad<I, A> {
    /// `PublishedRoutes.addresses` after a pass. Without the admin, a running Caddy serves
    /// what it last loaded or, after a restart, the Caddyfile, so only a stopped Caddy's
    /// empty routes are claimed.
    #[must_use]
    pub fn claim(&self, through_admin: bool, no_caddy: bool) -> Option<A> {
        if !through_admin {
            return no_caddy.then(A::default);
        }
        match self {
            Self::Loaded { addresses, .. } | Self::Served { addresses, .. } => {
                Some(addresses.clone())
            }
            Self::Unapplied | Self::Written { .. } => None,
        }
    }
}

pub const POSSIBLY_IN_PER_SERVICE: usize = 1024;
pub const POSSIBLY_IN: usize = 8 * POSSIBLY_IN_PER_SERVICE;

/// What the proxy may say it routes: a bound over every config its Caddy may run now and the
/// Caddyfile a restart reads, per Service and copy. `S` names a Service and `C` a copy.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum RouteEvidence<S, C> {
    /// This process hasn't confirmed a load since it started, or a probe left Caddy
    /// serving a config it didn't track. Caddy outlives the daemon, so it may serve anything.
    #[default]
    Unknown,
    Bounded(BTreeMap<S, BTreeMap<C, Routed>>),
}

impl<S: Ord + Clone, C: Ord + Clone> RouteEvidence<S, C> {
    /// Evidence after an outcome that leaves both the running config and the Caddyfile
    /// routing exactly `routes`.
    #[must_use]
    pub fn settled(routes: &BTreeMap<S, BTreeSet<C>>) -> Self {
        Self::Bounded(
            routes
                .iter()
                .map(|(service, copies)| {
                    let copies = copies.iter().map(|copy| (copy.clone(), Routed::In));
                    (service.clone(), copies.collect())
                })
                .collect(),
        )
    }

    #[must_use]
    pub fn widened(self, next: &BTreeMap<S, BTreeSet<C>>) -> Self {
        let Self::Bounded(mut routes) = self else {
            return Self::Unknown;
        };
        for (service, copies) in &mut routes {
            let kept = next.get(service);
            for (copy, routed) in copies.iter_mut() {
                if !kept.is_some_and(|kept| kept.contains(copy)) {
                    *routed = Routed::PossiblyIn;
                }
            }
        }
        for (service, copies) in next {
            let known = routes.entry(service.clone()).or_default();
            for copy in copies {
                known.entry(copy.clone()).or_insert(Routed::PossiblyIn);
            }
        }
        let possibly_in: Vec<usize> = routes
            .values()
            .map(|copies| {
                copies
                    .values()
                    .filter(|routed| **routed == Routed::PossiblyIn)
                    .count()
            })
            .collect();
        if possibly_in
            .iter()
            .any(|count| *count > POSSIBLY_IN_PER_SERVICE)
            || possibly_in.iter().sum::<usize>() > POSSIBLY_IN
        {
            return Self::Unknown;
        }
        Self::Bounded(routes)
    }

    #[must_use]
    pub fn answer(
        &self,
        asked: &BTreeMap<S, Asked<C>>,
    ) -> Option<BTreeMap<S, BTreeMap<C, Routed>>> {
        let Self::Bounded(routes) = self else {
            return None;
        };
        Some(
            asked
                .iter()
                .filter_map(|(service, asked)| {
                    let answered: BTreeMap<_, _> = routes
                        .get(service)?
                        .iter()
                        .filter(|(copy, _)| asked.names(copy))
                        .map(|(copy, routed)| (copy.clone(), *routed))
                        .collect();
                    (!answered.is_empty()).then(|| (service.clone(), answered))
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An input is its trace page's value and the container; `serves_as` leaves the value out.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Pass {
        page: u8,
        caddy: Option<u8>,
    }

    impl Input for Pass {
        type Caddy = u8;
        type Marker = u8;

        fn serves_as(&self, other: &Self) -> bool {
            self.caddy == other.caddy
        }

        fn caddy(&self) -> Option<&u8> {
            self.caddy.as_ref()
        }

        fn marker(&self) -> &u8 {
            &self.page
        }
    }

    type Load = CaddyLoad<Pass, u8>;

    const X: Pass = Pass {
        page: 0,
        caddy: Some(1),
    };
    const X_NEW_PAGE: Pass = Pass {
        page: 1,
        caddy: Some(1),
    };
    const Y: Pass = Pass {
        page: 0,
        caddy: Some(2),
    };
    const NO_CADDY: Pass = Pass {
        page: 0,
        caddy: None,
    };

    fn loaded(input: Pass) -> Load {
        CaddyLoad::Loaded {
            input,
            addresses: 7,
        }
    }

    fn served(input: Pass, file: CaddyFile) -> Load {
        CaddyLoad::Served {
            input,
            addresses: 7,
            file,
        }
    }

    fn pass(input: Pass, applied: Applied) -> PassOutcome<Pass, u8> {
        PassOutcome::Loaded {
            input,
            addresses: 9,
            applied,
            marker_after: Some(0),
        }
    }

    #[test]
    fn evidence_widened_past_the_doubt_cap_is_unknown() {
        let settled = RouteEvidence::<u8, usize>::Bounded(BTreeMap::new());
        let at_cap = BTreeMap::from([(0_u8, (1..=POSSIBLY_IN_PER_SERVICE).collect())]);
        let past_cap = BTreeMap::from([(0_u8, (1..=POSSIBLY_IN_PER_SERVICE + 1).collect())]);

        assert!(matches!(
            settled.clone().widened(&at_cap),
            RouteEvidence::Bounded(_)
        ));
        assert_eq!(settled.widened(&past_cap), RouteEvidence::Unknown);
    }

    #[test]
    fn evidence_widened_across_services_past_the_total_cap_is_unknown() {
        let mut evidence = RouteEvidence::<usize, usize>::Bounded(BTreeMap::new());
        let services = POSSIBLY_IN / POSSIBLY_IN_PER_SERVICE;
        for service in 0..services {
            let doubt = BTreeMap::from([(service, (1..=POSSIBLY_IN_PER_SERVICE).collect())]);
            evidence = evidence.widened(&doubt);
        }
        assert!(matches!(evidence, RouteEvidence::Bounded(_)));

        let one_more = BTreeMap::from([(services, BTreeSet::from([1]))]);
        assert_eq!(evidence.widened(&one_more), RouteEvidence::Unknown);
    }

    #[test]
    fn skip_holds_only_for_the_route_the_last_load_took() {
        let table: [(Load, bool, bool); 8] = [
            (loaded(X), true, true),
            (loaded(X), false, false),
            (CaddyLoad::Written { input: X }, false, true),
            (CaddyLoad::Written { input: X }, true, false),
            (CaddyLoad::Unapplied, true, false),
            (CaddyLoad::Unapplied, false, false),
            (served(X, CaddyFile::Current), true, false),
            (served(X, CaddyFile::Stale), false, false),
        ];
        let through = |admin: bool| {
            if admin {
                Through::Admin {
                    live: Some(&X.page),
                }
            } else {
                Through::File {
                    routes_bounded: true,
                }
            }
        };
        for (load, through_admin, skips) in table {
            assert_eq!(
                load.skip(&X, through(through_admin)),
                skips,
                "{load:?} {through_admin}"
            );
        }
        assert!(
            loaded(X).skip(&X_NEW_PAGE, through(true)),
            "the page's value is not compared"
        );
        assert!(!loaded(X).skip(&Y, through(true)));
        assert!(
            !Load::Written { input: X }.skip(
                &X,
                Through::File {
                    routes_bounded: false
                }
            ),
            "unknown route evidence rewrites the Caddyfile"
        );
        assert!(
            !loaded(X).skip(&X, Through::Admin { live: Some(&1) }),
            "Caddy runs another load's marker"
        );
    }

    #[test]
    fn a_pass_leaves_the_load_its_outcome_names() {
        let table: [(Load, PassOutcome<Pass, u8>, Load); 17] = [
            (
                loaded(X),
                PassOutcome::Cached { addresses: 9 },
                CaddyLoad::Loaded {
                    input: X,
                    addresses: 9,
                },
            ),
            (
                CaddyLoad::Unapplied,
                PassOutcome::Cached { addresses: 9 },
                CaddyLoad::Unapplied,
            ),
            (
                served(X, CaddyFile::Stale),
                PassOutcome::Cached { addresses: 9 },
                served(X, CaddyFile::Stale),
            ),
            (
                loaded(X),
                PassOutcome::Written { input: Y },
                CaddyLoad::Written { input: Y },
            ),
            (loaded(X), PassOutcome::WriteFailed, CaddyLoad::Unapplied),
            (loaded(X), PassOutcome::CaddyStarted, CaddyLoad::Unapplied),
            (loaded(X), PassOutcome::Unanswered, loaded(X)),
            (
                CaddyLoad::Unapplied,
                PassOutcome::Loaded {
                    input: Y,
                    addresses: 9,
                    applied: Applied::Ok,
                    marker_after: Some(1),
                },
                CaddyLoad::Unapplied,
            ),
            (
                CaddyLoad::Unapplied,
                pass(Y, Applied::Ok),
                CaddyLoad::Loaded {
                    input: Y,
                    addresses: 9,
                },
            ),
            (
                CaddyLoad::Unapplied,
                pass(Y, Applied::AfterServing(CaddyFile::Stale)),
                CaddyLoad::Served {
                    input: Y,
                    addresses: 9,
                    file: CaddyFile::Stale,
                },
            ),
            (
                CaddyLoad::Unapplied,
                pass(Y, Applied::AfterServing(CaddyFile::Current)),
                CaddyLoad::Served {
                    input: Y,
                    addresses: 9,
                    file: CaddyFile::Current,
                },
            ),
            (
                loaded(X),
                pass(X_NEW_PAGE, Applied::BeforeServing(Probe::Unchanged)),
                loaded(X),
            ),
            (
                loaded(X),
                pass(Y, Applied::BeforeServing(Probe::Unchanged)),
                CaddyLoad::Unapplied,
            ),
            (
                served(X, CaddyFile::Current),
                pass(X, Applied::BeforeServing(Probe::Unchanged)),
                served(X, CaddyFile::Current),
            ),
            (
                served(X, CaddyFile::Stale),
                pass(X, Applied::BeforeServing(Probe::Unchanged)),
                CaddyLoad::Unapplied,
            ),
            (
                loaded(X),
                pass(X, Applied::BeforeServing(Probe::Reloaded)),
                CaddyLoad::Unapplied,
            ),
            (
                loaded(X),
                pass(X, Applied::BeforeServing(Probe::Refused)),
                CaddyLoad::Unapplied,
            ),
        ];
        for (before, outcome, after) in table {
            assert_eq!(before.after(outcome), after, "{before:?} then {outcome:?}");
        }
    }

    #[test]
    fn a_refusal_stands_for_the_newest_container_only() {
        let written: Load = CaddyLoad::Written { input: X };
        assert_eq!(
            written.refused_by(Some(&2)),
            written,
            "a Caddyfile written without the admin stays"
        );
        assert_eq!(loaded(X).refused_by(Some(&1)), loaded(X));
        assert_eq!(loaded(X).refused_by(Some(&2)), CaddyLoad::Unapplied);
        assert_eq!(loaded(X).refused_by(None), CaddyLoad::Unapplied);
        assert_eq!(loaded(NO_CADDY).refused_by(None), CaddyLoad::Unapplied);
    }

    #[test]
    fn claim_names_what_the_admin_confirmed() {
        let table: [(Load, bool, bool, Option<u8>); 9] = [
            (loaded(X), true, false, Some(7)),
            (served(X, CaddyFile::Stale), true, false, Some(7)),
            (CaddyLoad::Written { input: X }, true, false, None),
            (CaddyLoad::Unapplied, true, true, None),
            (loaded(X), false, false, None),
            (loaded(X), false, true, Some(0)),
            (CaddyLoad::Written { input: X }, false, true, Some(0)),
            (CaddyLoad::Unapplied, false, true, Some(0)),
            (CaddyLoad::Unapplied, false, false, None),
        ];
        for (load, through_admin, no_caddy, claim) in table {
            assert_eq!(
                load.claim(through_admin, no_caddy),
                claim,
                "{load:?} {through_admin} {no_caddy}"
            );
        }
    }

    fn routes(copies: &[(char, u8)]) -> BTreeMap<char, BTreeSet<u8>> {
        let mut routes = BTreeMap::<char, BTreeSet<u8>>::new();
        for (service, copy) in copies {
            routes.entry(*service).or_default().insert(*copy);
        }
        routes
    }

    fn asking(copies: &[(char, u8)]) -> BTreeMap<char, Asked<u8>> {
        routes(copies)
            .into_iter()
            .map(|(service, copies)| (service, Asked::Copies(copies)))
            .collect()
    }

    fn answered(copies: &[(char, u8, Routed)]) -> BTreeMap<char, BTreeMap<u8, Routed>> {
        let mut answer = BTreeMap::<char, BTreeMap<u8, Routed>>::new();
        for (service, copy, routed) in copies {
            answer.entry(*service).or_default().insert(*copy, *routed);
        }
        answer
    }

    #[test]
    fn a_change_in_doubt_answers_only_what_every_config_agrees_on() {
        let asked = asking(&[('a', 1), ('a', 2), ('a', 3), ('b', 9)]);
        let before = RouteEvidence::settled(&routes(&[('a', 1), ('a', 2)]));
        assert_eq!(
            before.answer(&asked),
            Some(answered(&[('a', 1, Routed::In), ('a', 2, Routed::In)])),
            "an asked copy no config routes is left out"
        );
        let loading = before.widened(&routes(&[('a', 2), ('a', 3)]));
        assert_eq!(
            loading.answer(&asked),
            Some(answered(&[
                ('a', 1, Routed::PossiblyIn),
                ('a', 2, Routed::In),
                ('a', 3, Routed::PossiblyIn),
            ]))
        );
        assert_eq!(
            loading.clone().widened(&routes(&[('b', 9)])).answer(&asked),
            Some(answered(&[
                ('a', 1, Routed::PossiblyIn),
                ('a', 2, Routed::PossiblyIn),
                ('a', 3, Routed::PossiblyIn),
                ('b', 9, Routed::PossiblyIn),
            ])),
            "a second failure keeps every config either load may have left"
        );
        assert_eq!(
            loading.answer(&BTreeMap::from([('a', Asked::Every)])),
            Some(answered(&[
                ('a', 1, Routed::PossiblyIn),
                ('a', 2, Routed::In),
                ('a', 3, Routed::PossiblyIn),
            ])),
            "a whole-Service question names every copy any config may route"
        );
    }

    #[test]
    fn unknown_evidence_answers_nothing_until_an_outcome_settles_it() {
        let asked = asking(&[('a', 1)]);
        let unknown = RouteEvidence::<char, u8>::Unknown;
        assert_eq!(unknown.answer(&asked), None, "unknown is never empty");
        let widened = unknown.widened(&routes(&[('a', 1)]));
        assert_eq!(widened, RouteEvidence::Unknown);
        assert_eq!(
            RouteEvidence::settled(&routes(&[])).answer(&asked),
            Some(BTreeMap::new()),
            "a settled empty route answers that it routes none of them"
        );
    }

    #[test]
    fn a_refusal_or_a_caddy_started_mid_write_derives_again() {
        for (applied, derives) in [
            (Applied::Ok, false),
            (Applied::AfterServing(CaddyFile::Stale), false),
            (Applied::BeforeServing(Probe::Unchanged), false),
            (Applied::BeforeServing(Probe::Reloaded), false),
            (Applied::BeforeServing(Probe::Refused), true),
        ] {
            assert_eq!(pass(X, applied).derives_again(), derives, "{applied:?}");
        }
        assert!(!PassOutcome::<Pass, u8>::WriteFailed.derives_again());
        assert!(PassOutcome::<Pass, u8>::CaddyStarted.derives_again());
        assert!(PassOutcome::<Pass, u8>::Cached { addresses: 0 }.through_admin());
        assert!(!PassOutcome::<Pass, u8>::Written { input: X }.through_admin());
    }
}
