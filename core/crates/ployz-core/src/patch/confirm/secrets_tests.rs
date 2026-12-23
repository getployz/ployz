use std::collections::BTreeSet;

use uuid::Uuid;

use crate::patch::confirm::{SignedLine, signed_lines};
use crate::patch::{Base, Change, Edit, Patch};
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

/// `key` sealed for `scope`, its ciphertext told apart from another key's or scope's.
fn part(scope: SealedScope, key: &str) -> SealedValue {
    let mut bytes = vec![7; 48];
    bytes.extend(format!("{scope:?} {key}").into_bytes());
    SealedValue {
        sealed: Ciphertext::from_bytes(bytes),
        scope,
        key: key.into(),
    }
}

fn of(service: u128, key: &str) -> SealedValue {
    part(SealedScope::Service(Uuid::from_u128(service)), key)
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

/// Every line but a field's that `patch` makes, against copies of `running` by their IDs.
fn beside_fields(running: &[(u128, RequestedServiceSpec)], patch: &Patch) -> Vec<String> {
    let running: Vec<_> = (running.iter())
        .map(|(service, spec)| {
            spec.to_resolved(id(*service), ResolvedUpdateConfig::default())
                .unwrap()
        })
        .collect();
    signed_lines(patch, &Base::of(&running, true), &BTreeSet::new())
        .iter()
        .filter(|line| !matches!(line, SignedLine::Field { .. }))
        .map(ToString::to_string)
        .collect()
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
type Case = (
    &'static str,
    Vec<(u128, RequestedServiceSpec)>,
    Patch,
    Vec<&'static str>,
);

#[test]
fn every_secret_a_change_newly_opens_is_named_with_whose_it_is() {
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
    let changed_hook = |to| {
        Edit::PreDeploy(Change {
            from: reader().pre_deploy,
            to,
        })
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
            "an edited pre-deploy command",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![Edit::PreDeploy(Change {
                    from: None,
                    to: hook(Some(inside(vec![password()])), "migrate"),
                })],
            ),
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
            "a new Service's pre-deploy command",
            web_and_db(),
            added(RequestedServiceSpec {
                pre_deploy: hook(Some(inside(vec![password()])), "migrate"),
                ..api(vec![])
            }),
            vec!["api (new) reads db's secrets: DB_PASSWORD"],
        ),
        (
            "a value of the owner's that it no longer sets",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![set("URL", inside(vec![of(DB, "OLD_PASSWORD")]))],
            ),
            vec!["web (000000000000) reads db's secrets: OLD_PASSWORD"],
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
            "an identity two Services have, with a value neither sets now",
            vec![(DB, db()), (CACHE, holder("cache", DB, "CACHE_KEY"))],
            added(holder("api", DB, "OLD_PASSWORD")),
            vec![
                "api (new) opens db's secrets: DB_PASSWORD, OLD_PASSWORD",
                "api (new) opens cache's secrets: CACHE_KEY, OLD_PASSWORD",
            ],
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
            "plain text",
            web_and_db(),
            edited(WEB, "web", vec![set("LOG", EnvValue::Text("info".into()))]),
            vec![],
        ),
        (
            "a value the Service already reads, under another name",
            vec![(WEB, reader()), (DB, db())],
            edited(WEB, "web", vec![set("AGAIN", inside(vec![password()]))]),
            vec![],
        ),
        (
            "a pre-deploy command that keeps what it reads",
            vec![(WEB, reader()), (DB, db())],
            edited(
                WEB,
                "web",
                vec![changed_hook(hook(Some(inside(vec![password()])), "other"))],
            ),
            vec![],
        ),
        (
            "a value another edit says the Service already had",
            web_and_db(),
            edited(
                WEB,
                "web",
                vec![
                    set("URL", inside(vec![password()])),
                    Edit::Var {
                        key: "OLD_URL".into(),
                        from: Some(inside(vec![password()])),
                        to: None,
                    },
                ],
            ),
            vec!["web (000000000000) reads db's secrets: DB_PASSWORD"],
        ),
        (
            "a value only one of the copies it lands on read",
            vec![(WEB, reader()), (WEB, web()), (DB, db())],
            edited(
                WEB,
                "web",
                vec![
                    set("AGAIN", inside(vec![password()])),
                    Edit::Var {
                        key: "URL".into(),
                        from: Some(inside(vec![password()])),
                        to: None,
                    },
                ],
            ),
            vec!["web (000000000000) reads db's secrets: DB_PASSWORD"],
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
            "a value only a stopped copy read",
            vec![(WEB, web()), (WEB, reader()), (DB, db())],
            edited(WEB, "web", vec![set("AGAIN", inside(vec![password()]))]),
            vec!["web (000000000000) reads db's secrets: DB_PASSWORD"],
        ),
    ];
    let wrong: Vec<String> = (cases.into_iter())
        .map(|(case, running, patch, lines)| (case, beside_fields(&running, &patch), lines))
        .filter(|(_, said, lines)| said != lines)
        .map(|(case, said, lines)| format!("{case}\n  said   {said:?}\n  wanted {lines:?}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
