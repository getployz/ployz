use std::collections::BTreeSet;

use uuid::Uuid;

use crate::patch::confirm::{SignedLine, signed_lines};
use crate::patch::{Base, Change, Edit, Patch, edits_between, overlay};
use crate::{
    Ciphertext, EnvPart, EnvValue, Namespace, PreDeployHook, RequestedServiceSpec,
    ResolvedUpdateConfig, SealedIdentity, SealedScope, SealedValue, ServiceId, Template,
};

const WEB: u128 = 1;
const DB: u128 = 2;
const CACHE: u128 = 3;
/// A Service no Server lists.
const GONE: u128 = 9;

fn namespace() -> Namespace {
    Namespace::parse("shop--production").unwrap()
}

fn identity(service: u128) -> SealedIdentity {
    SealedIdentity {
        organization: "standalone".into(),
        environment: namespace().environment_id(),
        service: Uuid::from_u128(service),
    }
}

fn elsewhere(service: u128) -> SealedIdentity {
    SealedIdentity {
        environment: Uuid::from_u128(77),
        ..identity(service)
    }
}

/// `key` sealed under `by` for `scope`, its ciphertext saying so in the clear: a Server opens it
/// only for a spec in the same Organization and Environment.
fn sealed(by: &SealedIdentity, scope: SealedScope, key: &str) -> SealedValue {
    let mut bytes = vec![7; 48];
    bytes.extend(format!("{} {} {scope:?} {key}", by.organization, by.environment).into_bytes());
    SealedValue {
        sealed: Ciphertext::from_bytes(bytes),
        scope,
        key: key.into(),
    }
}

fn owned(by: &SealedIdentity, key: &str) -> SealedValue {
    sealed(by, SealedScope::Service(by.service), key)
}

fn part(scope: SealedScope, key: &str) -> SealedValue {
    sealed(&identity(WEB), scope, key)
}

fn of(service: u128, key: &str) -> SealedValue {
    owned(&identity(service), key)
}

fn whole(value: SealedValue) -> EnvValue {
    EnvValue::Sealed(value)
}

fn inside(values: Vec<SealedValue>) -> EnvValue {
    EnvValue::Template(Template {
        template: values.into_iter().map(EnvPart::Sealed).collect(),
    })
}

fn hook(value: Option<EnvValue>, command: &str) -> Option<PreDeployHook> {
    let mut hook: PreDeployHook =
        serde_json::from_value(serde_json::json!({ "command": [command] })).unwrap();
    hook.environment
        .extend(value.map(|value| ("HOOK".to_owned(), value)));
    Some(hook)
}

fn spec(
    name: &str,
    identity: Option<SealedIdentity>,
    environment: Vec<(&str, EnvValue)>,
) -> RequestedServiceSpec {
    let mut spec: RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "nginx:1.28-alpine", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
    }))
    .unwrap();
    spec.container.sealed_identity = identity;
    spec.container.environment = (environment.into_iter())
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    spec
}

/// A Service with secrets of its own, sealed whole as every client seals them.
fn holder(name: &str, service: u128, key: &str) -> RequestedServiceSpec {
    spec(
        name,
        Some(identity(service)),
        vec![(key, whole(of(service, key)))],
    )
}

fn id(service: u128) -> ServiceId {
    ServiceId::parse(format!("{service:032x}")).unwrap()
}

type Copies = Vec<(u128, RequestedServiceSpec)>;

/// What the Servers that answered list, from the copies that run and those that stopped beside
/// them.
fn base(running: &Copies, stopped: &Copies, complete: bool) -> Base {
    let resolved = |copies: &Copies| -> Vec<_> {
        (copies.iter())
            .map(|(service, spec)| {
                spec.to_resolved(id(*service), ResolvedUpdateConfig::default())
                    .unwrap()
            })
            .collect()
    };
    Base::of(&resolved(running), complete).beside(&resolved(stopped))
}

/// Every line but a field's that `patch` makes against `base`.
fn beside_fields(patch: &Patch, base: &Base) -> Vec<SignedLine> {
    let mut lines = signed_lines(patch, base, &BTreeSet::new());
    lines.retain(|line| !matches!(line, SignedLine::Field { .. }));
    lines
}

fn edited(service: u128, name: &str, edits: Vec<Edit>) -> Patch {
    let mut patch = Patch::empty(namespace());
    for edit in edits {
        patch.stage(id(service), name.parse().unwrap(), edit);
    }
    patch
}

fn added(spec: RequestedServiceSpec) -> Patch {
    let mut patch = Patch::empty(namespace());
    patch.put_new(spec);
    patch
}

fn set(key: &str, to: EnvValue) -> Edit {
    Edit::Var {
        key: key.into(),
        from: None,
        to: Some(to),
    }
}

fn opens_for(from: Option<SealedIdentity>, to: SealedIdentity) -> Edit {
    Edit::SealedIdentity(Change { from, to: Some(to) })
}

/// What is changed, the copies the Servers list, the change, and its lines.
type Case = (&'static str, Copies, Patch, Vec<&'static str>);

/// What each kind of line says. That none is missing is
/// [`no_deploy_opens_another_service_s_secret_unsaid`]'s to show.
#[test]
fn each_secret_a_change_opens_reads_as_whose_it_is() {
    let web = || holder("web", WEB, "TOKEN");
    let db = || holder("db", DB, "DB_PASSWORD");
    let password = || of(DB, "DB_PASSWORD");
    let api = |environment| spec("api", Some(identity(4)), environment);
    let shared = || part(SealedScope::Shared, "LICENSE");
    let reader = || {
        let mut web = web();
        (web.container.environment).insert("URL".into(), inside(vec![password()]));
        web.pre_deploy = hook(Some(inside(vec![password()])), "migrate");
        web
    };
    let unnamed = || {
        let mut web = reader();
        web.container.sealed_identity = None;
        web
    };
    let holder_elsewhere = || {
        let mut web = web();
        web.container.sealed_identity = Some(elsewhere(WEB));
        web
    };
    let web_and_db = || vec![(WEB, web()), (DB, db())];

    let cases: Vec<Case> = vec![
        (
            "an edited variable",
            web_and_db(),
            edited(WEB, "web", vec![set("URL", inside(vec![password()]))]),
            vec!["web (000000000000) reads db's secrets: DB_PASSWORD"],
        ),
        (
            "a new Service, of two owners",
            web_and_db(),
            added(api(vec![(
                "URL",
                inside(vec![password(), of(WEB, "TOKEN")]),
            )])),
            vec![
                "api (new) reads web's secrets: TOKEN",
                "api (new) reads db's secrets: DB_PASSWORD",
            ],
        ),
        (
            "another Service's identity",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![opens_for(Some(identity(WEB)), identity(DB))],
            ),
            vec!["web (000000000000) opens db's secrets: DB_PASSWORD"],
        ),
        (
            "a value of a Service with the same identity",
            vec![(WEB, web()), (CACHE, holder("cache", WEB, "CACHE_KEY"))],
            edited(
                WEB,
                "web",
                vec![set("CACHE_KEY", whole(of(WEB, "CACHE_KEY")))],
            ),
            vec!["web (000000000000) reads cache's secrets: CACHE_KEY"],
        ),
        (
            "an owner no Server lists",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![set("URL", inside(vec![of(GONE, "OLD_TOKEN")]))],
            ),
            vec![
                "web (000000000000) reads secrets that belong to a Service your Servers don't list: OLD_TOKEN",
            ],
        ),
        (
            "an identity no Server lists, in place of the Service's own",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![
                    opens_for(Some(identity(WEB)), identity(GONE)),
                    set("OLD_TOKEN", whole(of(GONE, "OLD_TOKEN"))),
                ],
            ),
            vec![
                "web (000000000000) reads secrets that belong to a Service your Servers don't list: OLD_TOKEN",
            ],
        ),
        (
            "a shared value no listed Service holds",
            web_and_db(),
            added(api(vec![("LICENSE", whole(shared()))])),
            vec![
                "api (new) reads shared secrets that none of your Servers' Services hold: LICENSE",
            ],
        ),
        (
            "a shared value another Service holds",
            vec![
                (WEB, web()),
                (
                    DB,
                    spec("db", Some(identity(DB)), vec![("LICENSE", whole(shared()))]),
                ),
            ],
            edited(WEB, "web", vec![set("LICENSE", whole(shared()))]),
            vec!["web (000000000000) opens shared secrets also held by db: LICENSE"],
        ),
        (
            "another Environment's identity",
            web_and_db(),
            added(spec(
                "api",
                Some(elsewhere(GONE)),
                vec![("OLD_TOKEN", whole(of(GONE, "OLD_TOKEN")))],
            )),
            vec!["api (new) opens secrets sealed for another Environment: OLD_TOKEN"],
        ),
        (
            "a new Service with secrets of its own",
            web_and_db(),
            added(holder("api", 4, "TOKEN")),
            vec![
                "api (new) starts with saved secrets sealed under an identity none of your Servers' Services has: TOKEN",
            ],
        ),
        (
            "a running Service's first secret",
            vec![(WEB, spec("web", None, vec![]))],
            edited(
                WEB,
                "web",
                vec![
                    opens_for(None, identity(WEB)),
                    set("TOKEN", whole(of(WEB, "TOKEN"))),
                ],
            ),
            vec![
                "web (000000000000) starts with saved secrets sealed under an identity none of your Servers' Services has: TOKEN",
            ],
        ),
        (
            "one more secret of the Service's own",
            web_and_db(),
            edited(WEB, "web", vec![set("KEY", whole(of(WEB, "KEY")))]),
            vec![],
        ),
        (
            "an identity one copy already has, on a Service that reads another's",
            vec![(WEB, unnamed()), (WEB, reader()), (DB, db())],
            edited(WEB, "web", vec![opens_for(None, identity(WEB))]),
            vec![
                "web (000000000000) reads db's secrets: DB_PASSWORD",
                "web (000000000000) starts with saved secrets sealed under an identity none of your Servers' Services has: TOKEN",
            ],
        ),
        (
            "another Environment's identity one copy already has",
            vec![(WEB, web()), (WEB, holder_elsewhere()), (DB, db())],
            edited(
                WEB,
                "web",
                vec![opens_for(Some(identity(WEB)), elsewhere(WEB))],
            ),
            vec!["web (000000000000) opens secrets sealed for another Environment: TOKEN"],
        ),
        (
            "an identity that opens a value the Service holds and couldn't open",
            vec![
                (
                    WEB,
                    spec(
                        "web",
                        Some(identity(WEB)),
                        vec![("OLD_TOKEN", whole(of(GONE, "OLD_TOKEN")))],
                    ),
                ),
                (DB, db()),
            ],
            edited(
                WEB,
                "web",
                vec![opens_for(Some(identity(WEB)), identity(GONE))],
            ),
            vec![
                "web (000000000000) reads secrets that belong to a Service your Servers don't list: OLD_TOKEN",
            ],
        ),
        (
            "a first secret one copy already has",
            vec![(WEB, spec("web", None, vec![])), (WEB, web())],
            edited(
                WEB,
                "web",
                vec![
                    opens_for(None, identity(WEB)),
                    set("TOKEN", whole(of(WEB, "TOKEN"))),
                ],
            ),
            vec![
                "web (000000000000) starts with saved secrets sealed under an identity none of your Servers' Services has: TOKEN",
            ],
        ),
        (
            "one identity given to two running Services with no secrets yet",
            vec![
                (WEB, spec("web", None, vec![])),
                (DB, spec("db", None, vec![])),
            ],
            {
                let mut patch = edited(WEB, "web", vec![opens_for(None, identity(DB))]);
                for edit in [
                    opens_for(None, identity(DB)),
                    set("DB_PASSWORD", whole(password())),
                ] {
                    patch.stage(id(DB), "db".parse().unwrap(), edit);
                }
                patch
            },
            vec![
                "web (000000000000) opens db's secrets: DB_PASSWORD",
                "db (000000000000) opens web's secrets: DB_PASSWORD",
            ],
        ),
    ];
    let unanswered: Vec<Case> = vec![
        (
            "a first secret, which may be one of an unread Service",
            vec![(WEB, spec("web", None, vec![]))],
            edited(
                WEB,
                "web",
                vec![
                    opens_for(None, identity(DB)),
                    set("DB_PASSWORD", whole(password())),
                ],
            ),
            vec![
                "web (000000000000) starts with saved secrets that may belong to a Service on a Server that didn't answer: DB_PASSWORD",
            ],
        ),
        (
            "an owner no Server that answered lists",
            vec![(WEB, web())],
            edited(
                WEB,
                "web",
                vec![
                    set("URL", inside(vec![password()])),
                    set("LICENSE", whole(shared())),
                ],
            ),
            vec![
                "web (000000000000) reads secrets that may belong to a Service on a Server that didn't answer: DB_PASSWORD",
                "web (000000000000) reads shared secrets that a Service on a Server that didn't answer may hold: LICENSE",
            ],
        ),
        (
            "an owner a Server that answered lists",
            web_and_db(),
            edited(WEB, "web", vec![set("URL", inside(vec![password()]))]),
            vec!["web (000000000000) reads db's secrets: DB_PASSWORD"],
        ),
    ];
    let cases = (cases.into_iter().map(|case| (true, case)))
        .chain(unanswered.into_iter().map(|case| (false, case)));
    let wrong: Vec<String> = cases
        .map(|(complete, (case, running, patch, lines))| {
            let said = beside_fields(&patch, &base(&running, &Vec::new(), complete));
            let said: Vec<String> = said.iter().map(ToString::to_string).collect();
            (case, said, lines)
        })
        .filter(|(_, said, lines)| said != lines)
        .map(|(case, said, lines)| format!("{case}\n  said   {said:?}\n  wanted {lines:?}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A small, repeatable source of choices.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % sides as u64).unwrap()
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from.get(self.roll(from.len())).unwrap().clone()
    }

    /// A Service as a Server would start it: under no identity or any, holding some of its own
    /// secrets whole and some of anyone's in a template or its pre-deploy command.
    fn service(&mut self, name: &str) -> RequestedServiceSpec {
        let everyone = [WEB, DB, CACHE, GONE];
        let service = self.pick(&everyone);
        let by = match self.roll(8) {
            0 | 1 => return spec(name, None, vec![]),
            2 => elsewhere(service),
            _ => identity(service),
        };
        let mut made = spec(name, Some(by.clone()), vec![]);
        for key in ["A", "B"] {
            let value = match self.roll(5) {
                0 => whole(owned(&by, key)),
                1 => whole(sealed(&by, SealedScope::Shared, key)),
                2 => inside(vec![self.anyone(&by), self.anyone(&by)]),
                _ => continue,
            };
            made.container.environment.insert(key.into(), value);
        }
        if self.roll(4) == 0 {
            made.pre_deploy = hook(Some(inside(vec![self.anyone(&by)])), "migrate");
        }
        made
    }

    /// Any Service's secret, or a Shared one, from where `by` is: no other opens for it.
    fn anyone(&mut self, by: &SealedIdentity) -> SealedValue {
        let service = Uuid::from_u128(self.pick(&[WEB, DB, CACHE, GONE]));
        let scope = self.pick(&[SealedScope::Service(service), SealedScope::Shared]);
        let key = self.pick(&["A", "B"]);
        sealed(by, scope, key)
    }
}

/// What a Server opens for `spec`: each value by its ciphertext, as sealing binds it to an
/// Organization, an Environment, a scope and a key.
fn opened(spec: &RequestedServiceSpec) -> BTreeSet<Vec<u8>> {
    let Some(by) = &spec.container.sealed_identity else {
        return BTreeSet::new();
    };
    let hook = spec.pre_deploy.iter().flat_map(|hook| &hook.environment);
    (spec.container.environment.iter().chain(hook))
        .flat_map(|(name, value)| {
            let bound = |part: &SealedValue| {
                part.key == *name
                    && (part.scope == SealedScope::Shared
                        || part.scope == SealedScope::Service(by.service))
            };
            let whole = matches!(value, EnvValue::Sealed(_));
            (value.sealed_parts().into_iter())
                .filter(move |part| !whole || bound(part))
                .filter(|part| part.sealed == sealed(by, part.scope, &part.key).sealed)
                .map(|part| part.sealed.as_bytes().to_vec())
        })
        .collect()
}

/// Every ciphertext in `spec`, whether or not it opens there.
fn held(spec: &RequestedServiceSpec) -> BTreeSet<Vec<u8>> {
    let hook = spec
        .pre_deploy
        .iter()
        .flat_map(|hook| hook.environment.values());
    (spec.container.environment.values().chain(hook))
        .flat_map(EnvValue::sealed_parts)
        .map(|part| part.sealed.as_bytes().to_vec())
        .collect()
}

/// Whether `value` was sealed for `by`'s own Service.
fn is_owned(value: &[u8], by: &SealedIdentity) -> bool {
    ["A", "B"]
        .iter()
        .any(|key| owned(by, key).sealed.as_bytes() == value)
}

/// The names a review gives `on` as those whose secrets it opens.
fn named(lines: &[SignedLine], on: &str) -> BTreeSet<String> {
    (lines.iter())
        .filter_map(|line| match line {
            SignedLine::Opens { service, owner, .. }
            | SignedLine::Reads { service, owner, .. }
            | SignedLine::Shares {
                service,
                holder: owner,
                ..
            } => Some((service, owner)),
            SignedLine::Field { .. }
            | SignedLine::Removed { .. }
            | SignedLine::Foreign { .. }
            | SignedLine::Unlisted { .. }
            | SignedLine::Saved { .. } => None,
        })
        .filter(|(service, _)| service.to_string().split(' ').next() == Some(on))
        .map(|(_, owner)| owner.clone())
        .collect()
}

/// The keys `line` says of every Service that none has or holds, when it says so.
fn of_nobody(line: &SignedLine) -> Option<&[String]> {
    match line {
        SignedLine::Unlisted {
            keys, unanswered, ..
        }
        | SignedLine::Saved {
            keys, unanswered, ..
        } => (!unanswered).then_some(keys),
        SignedLine::Field { .. }
        | SignedLine::Removed { .. }
        | SignedLine::Opens { .. }
        | SignedLine::Reads { .. }
        | SignedLine::Foreign { .. }
        | SignedLine::Shares { .. } => None,
    }
}

/// Whether `lands` holds a secret named `key` that none of `others` has the identity of or,
/// when it is Shared, holds.
fn is_nobody_s(key: &str, lands: &RequestedServiceSpec, others: &[&RequestedServiceSpec]) -> bool {
    let hook = lands.pre_deploy.iter().flat_map(|hook| &hook.environment);
    (lands.container.environment.iter().chain(hook))
        .flat_map(|(_, value)| value.sealed_parts())
        .filter(|part| part.key == key)
        .any(|part| {
            let value = part.sealed.as_bytes();
            !others.iter().any(|other| {
                held(other).contains(value) && part.scope == SealedScope::Shared
                    || (other.container.sealed_identity.as_ref())
                        .is_some_and(|by| is_owned(value, by))
            })
        })
}

/// Each spec's name, identity and secrets, for a failure to read.
fn brief<'a>(specs: impl Iterator<Item = &'a RequestedServiceSpec>) -> String {
    let secrets = |spec: &RequestedServiceSpec| {
        (held(spec).iter())
            .map(|value| String::from_utf8_lossy(value.get(48..).unwrap()).into_owned())
            .collect::<Vec<_>>()
    };
    specs
        .map(|spec| {
            let by =
                (spec.container.sealed_identity.as_ref()).map(|by| (by.environment, by.service));
            format!("\n  {} {by:?} {:?}", spec.name, secrets(spec))
        })
        .collect()
}

#[test]
fn no_deploy_opens_another_service_s_secret_unsaid() {
    const SERVICES: [(u128, &str); 3] = [(WEB, "web"), (DB, "db"), (CACHE, "cache")];
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let (mut deploys, mut opening, mut quiet, mut unread) = (0, 0, 0, 0);
    for _ in 0..3_000 {
        let (mut running, mut stopped) = (Copies::new(), Copies::new());
        let mut patch = Patch::empty(namespace());
        for (service, name) in SERVICES {
            if dice.roll(6) == 0 {
                continue;
            }
            let first = dice.service(name);
            let target = dice.service(name);
            running.push((service, first.clone()));
            // A Deploy that stopped partway left one copy as this one leaves them all.
            if dice.roll(4) == 0 {
                running.push((service, target.clone()));
            }
            if dice.roll(3) == 0 {
                stopped.push((service, dice.service(name)));
            }
            match dice.roll(5) {
                0 => {}
                1 => patch.remove(id(service), name.parse().unwrap()),
                _ => {
                    for edit in edits_between(&first, &target).unwrap() {
                        patch.stage(id(service), name.parse().unwrap(), edit);
                    }
                    if dice.roll(4) == 0 {
                        let decoy = Edit::Var {
                            key: "OLD".into(),
                            from: Some(inside(vec![dice.anyone(&identity(WEB))])),
                            to: None,
                        };
                        patch.stage(id(service), name.parse().unwrap(), decoy);
                    }
                }
            }
        }
        if dice.roll(3) == 0 {
            patch.put_new(dice.service("api"));
        }
        // Copies on a Server that didn't answer: the review never sees them.
        let silent = dice.roll(3) == 0;
        let mut hidden = Copies::new();
        for copies in [&mut running, &mut stopped] {
            hidden.extend(copies.extract_if(.., |_| silent && dice.roll(3) == 0));
        }
        // As clients read them: the stopped copies of a Service none of whose copies runs say
        // what it is.
        let runs: BTreeSet<u128> = running.iter().map(|(service, _)| *service).collect();
        running.extend(stopped.extract_if(.., |(service, _)| !runs.contains(service)));
        let base = base(&running, &stopped, !silent);
        let landed = overlay(&patch, &base);
        // A Server refuses to start secrets under no identity.
        let refused = (landed.targets.iter()).any(|target| {
            target.spec.container.sealed_identity.is_none() && !held(&target.spec).is_empty()
        });
        if !landed.conflicts.is_empty() || landed.targets.is_empty() || refused {
            continue;
        }
        deploys += 1;
        let lines = beside_fields(&patch, &base);
        // Every spec of a Service: as it ran, as its stopped copies did and as it lands.
        let specs = |on: &str| -> Vec<&RequestedServiceSpec> {
            (running.iter().chain(&stopped).map(|(_, spec)| spec))
                .chain(landed.targets.iter().map(|target| &target.spec))
                .filter(|spec| spec.name.as_str() == on)
                .collect()
        };
        let copies = |on: &str| -> Vec<&RequestedServiceSpec> {
            (running.iter().map(|(_, spec)| spec))
                .filter(|spec| spec.name.as_str() == on)
                .collect()
        };
        let every_copy_has = |on: &str, by: &SealedIdentity| {
            let copies = copies(on);
            !copies.is_empty()
                && (copies.iter()).all(|copy| copy.container.sealed_identity.as_ref() == Some(by))
        };
        for target in &landed.targets {
            let on = target.spec.name.as_str();
            let seen = running.iter().chain(&stopped).chain(&hidden);
            let others: Vec<&RequestedServiceSpec> = (seen.map(|(_, spec)| spec))
                .chain(landed.targets.iter().map(|target| &target.spec))
                .filter(|spec| spec.name.as_str() != on)
                .collect();
            for line in (lines.iter()).filter(|line| line.to_string().starts_with(on)) {
                for key in of_nobody(line).into_iter().flatten() {
                    assert!(
                        is_nobody_s(key, &target.spec, &others),
                        "{line}\nthough a Service has {key}\nseen {}\nhidden {}\nlands {}",
                        brief(running.iter().chain(&stopped).map(|(_, spec)| spec)),
                        brief(hidden.iter().map(|(_, spec)| spec)),
                        brief(std::iter::once(&target.spec)),
                    );
                }
                let says_unanswered = line.to_string().contains("didn't answer");
                assert!(silent || !says_unanswered, "every Server answered: {line}");
                unread += usize::from(says_unanswered);
            }
            let before = (copies(on).into_iter().map(opened))
                .reduce(|one, other| &one & &other)
                .unwrap_or_default();
            let new = &opened(&target.spec) - &before;
            let mut whose = BTreeSet::new();
            for other in ["web", "db", "cache", "api"]
                .into_iter()
                .filter(|other| *other != on)
            {
                let theirs = specs(other);
                let has = |by: &SealedIdentity| {
                    (theirs.iter()).any(|spec| spec.container.sealed_identity.as_ref() == Some(by))
                };
                let sealed_for_it = (theirs.iter())
                    .filter_map(|spec| spec.container.sealed_identity.as_ref())
                    .any(|by| new.iter().any(|value| is_owned(value, by)));
                let shared_with_it = (theirs.iter()).any(|spec| {
                    (held(spec).intersection(&new))
                        .any(|value| String::from_utf8_lossy(value).contains("Shared"))
                });
                // One identity opens whatever either Service is given next.
                let one_identity =
                    (target.spec.container.sealed_identity.as_ref()).is_some_and(|by| {
                        let lands = (landed.targets.iter()).any(|target| {
                            target.spec.name.as_str() == other
                                && target.spec.container.sealed_identity.as_ref() == Some(by)
                        });
                        has(by) && (!every_copy_has(on, by) || lands && !every_copy_has(other, by))
                    });
                if sealed_for_it || shared_with_it || one_identity {
                    whose.insert(other.to_owned());
                }
            }
            assert_eq!(
                named(&lines, on),
                whose,
                "whose secrets {on} opens
running {}
stopped {}
lands {}
said {lines:#?}",
                brief(running.iter().map(|(_, spec)| spec)),
                brief(stopped.iter().map(|(_, spec)| spec)),
                brief(landed.targets.iter().map(|target| &target.spec)),
            );
            opening += usize::from(!whose.is_empty());
            quiet += usize::from(whose.is_empty());
        }
    }
    assert!(
        deploys > 500 && opening > 300 && quiet > 200 && unread > 100,
        "{deploys} {opening} {quiet} {unread}"
    );
}
