use ployz_core::ResolvedServiceSpec;
use ployz_core::patch::Edit;
use serde_json::Value;

use super::*;

fn copy(ports: Value) -> ResolvedServiceSpec {
    serde_json::from_value(json!({
        "service_id": "0123456789abcdef0123456789abcdef",
        "name": "web",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "nginx:1.29-alpine", "pull_policy": "missing", "restart": {"name": "unless-stopped"}, "environment": {"PORT": "3000"}},
        "ports": ports,
    }))
    .unwrap()
}

fn ingress(host: &str, port: u16, login: Option<Value>) -> Value {
    let mut publication = json!({
        "mode": "ingress", "hostname": host, "load_balancer_port": 443,
        "container_port": port, "http_protocol": "https",
    });
    if let (Some(login), Some(fields)) = (login, publication.as_object_mut()) {
        fields.insert("mode".into(), json!("ingress_login"));
        fields.insert("login".into(), login);
    }
    publication
}

fn patch() -> Patch {
    Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap())
}

/// A copy of another Service, api, publishing `ports`.
fn api(ports: Value) -> ResolvedServiceSpec {
    let mut spec = copy(ports);
    spec.service_id = serde_json::from_value(json!("fedcba9876543210fedcba9876543210")).unwrap();
    spec.name = ServiceName::parse("api").unwrap();
    spec
}

/// `ployz domain ARGV` staged on the Services `copies` run, on top of `patch`.
fn run(
    copies: &[&ResolvedServiceSpec],
    patch: &mut Patch,
    argv: &[&str],
) -> Result<Staged, RpcErrorCode> {
    let command = Command::new("domain")
        .subcommand(add_command(Command::new("add")))
        .subcommand(set_command(Command::new("set")))
        .subcommand(remove_command(Command::new("rm")));
    let root = command
        .try_get_matches_from(std::iter::once(&"domain").chain(argv))
        .map_err(|_| RpcErrorCode::InvalidArgument)?;
    let change = match root.subcommand_name() {
        Some("add") => Change::add(&root),
        Some("set") => Change::set(&root),
        _ => Change::remove(&root),
    }
    .map_err(|error| error.report().code)?;
    let base = Base::of(copies.iter().copied(), true);
    let named = |_: &Patch, typed: &str| -> Result<Named, Error> {
        let copies: Vec<_> = (copies.iter())
            .filter(|copy| copy.name.as_str() == typed)
            .collect();
        let first = copies.first().expect("the Service runs");
        let mut specs: Vec<_> = copies.iter().map(|copy| copy.to_requested()).collect();
        specs.dedup();
        Ok(Named::Running {
            id: first.service_id,
            name: first.name.clone(),
            specs,
        })
    };
    stage(&base, patch, &change, &named, &"shop--production").map_err(|error| error.report().code)
}

/// The ports `argv` leaves Service web with, running `was` with nothing staged.
fn ports_after(was: &ResolvedServiceSpec, argv: &[&str]) -> Result<Value, RpcErrorCode> {
    let mut patch = patch();
    run(&[was], &mut patch, argv)?;
    let landed = super::super::setting::with_staged(&was.to_requested(), &patch, was.service_id);
    Ok(serde_json::to_value(landed.ports).unwrap())
}

/// A case's name, what runs, the command, and the ports it leaves or its refusal.
type FlagCase<'a> = (
    &'a str,
    &'a ResolvedServiceSpec,
    Vec<&'a str>,
    Result<Value, RpcErrorCode>,
);

/// A case's name, what runs, what's staged first, then the add, the domain it makes and
/// where its login came from.
type AddCase<'a> = (
    &'a str,
    Vec<&'a ResolvedServiceSpec>,
    Vec<Vec<&'a str>>,
    Vec<&'a str>,
    Value,
    Option<Inherited>,
);

#[test]
fn each_flag_combination_stages_its_ports_or_is_refused() {
    let app = ingress("app.example.com", 3000, None);
    let webhook = || Some(json!({"open": ["/webhook/*"]}));
    let gate = ingress("app.example.com", 3000, webhook());
    let open = copy(json!([app]));
    let gated = copy(json!([gate]));
    let twice = copy(json!([
        app,
        ingress("app.example.com", 3000, Some(json!({}))),
        ingress("other.example.com", 3000, None),
    ]));
    let new = |login| ingress("new.example.com", 3000, login);
    let cases: Vec<FlagCase<'_>> = vec![
        (
            "add takes PORT",
            &open,
            vec!["add", "web", "new.example.com"],
            Ok(json!([app, new(None)])),
        ),
        (
            "add --port",
            &open,
            vec!["add", "web", "New.Example.com", "--port", "9000"],
            Ok(json!([app, ingress("new.example.com", 9000, None)])),
        ),
        (
            "add --login",
            &open,
            vec!["add", "web", "new.example.com", "--login"],
            Ok(json!([app, new(Some(json!({})))])),
        ),
        (
            "add --login on",
            &open,
            vec!["add", "web", "new.example.com", "--login", "on"],
            Ok(json!([app, new(Some(json!({})))])),
        ),
        (
            "add with paths and header",
            &open,
            vec![
                "add",
                "web",
                "new.example.com",
                "--login-only",
                "/admin/*",
                "--login-only",
                "/ops",
                "--login-user-header",
                "X-WEBAUTH-USER",
            ],
            Ok(json!([
                app,
                new(Some(
                    json!({"only": ["/admin/*", "/ops"], "user_header": "X-WEBAUTH-USER"})
                ))
            ])),
        ),
        (
            "add takes the Service's login",
            &gated,
            vec!["add", "web", "new.example.com"],
            Ok(json!([gate, new(webhook())])),
        ),
        (
            "add --login off stays public",
            &gated,
            vec!["add", "web", "new.example.com", "--login", "off"],
            Ok(json!([gate, new(None)])),
        ),
        (
            "add --login=off stays public",
            &gated,
            vec!["add", "web", "new.example.com", "--login=off"],
            Ok(json!([gate, new(None)])),
        ),
        (
            "add an existing host",
            &open,
            vec!["add", "web", "app.example.com"],
            Err(RpcErrorCode::Conflict),
        ),
        (
            "open and only",
            &open,
            vec![
                "add",
                "web",
                "new.example.com",
                "--login-open",
                "/a",
                "--login-only",
                "/b",
            ],
            Err(RpcErrorCode::InvalidArgument),
        ),
        (
            "off with paths",
            &open,
            vec![
                "set",
                "app.example.com",
                "--login",
                "off",
                "--login-open",
                "/a",
            ],
            Err(RpcErrorCode::InvalidArgument),
        ),
        (
            "off with a header",
            &open,
            vec![
                "add",
                "web",
                "new.example.com",
                "--login=off",
                "--login-user-header",
                "X-User",
            ],
            Err(RpcErrorCode::InvalidArgument),
        ),
        (
            "a path that isn't one",
            &open,
            vec!["set", "app.example.com", "--login-open", "webhook"],
            Err(RpcErrorCode::InvalidArgument),
        ),
        (
            "set without a change",
            &open,
            vec!["set", "app.example.com"],
            Err(RpcErrorCode::InvalidArgument),
        ),
        (
            "set --login",
            &open,
            vec!["set", "app.example.com", "--login"],
            Ok(json!([ingress("app.example.com", 3000, Some(json!({})))])),
        ),
        (
            "set --login off",
            &gated,
            vec!["set", "app.example.com", "--login", "off"],
            Ok(json!([app])),
        ),
        (
            "set --port keeps the login",
            &gated,
            vec!["set", "app.example.com", "--port", "4000"],
            Ok(json!([ingress("app.example.com", 4000, webhook())])),
        ),
        (
            "set login flags replace the whole login",
            &gated,
            vec!["set", "app.example.com", "--login-user-header", "X-User"],
            Ok(json!([ingress(
                "app.example.com",
                3000,
                Some(json!({"user_header": "X-User"}))
            )])),
        ),
        (
            "set a host nobody has",
            &open,
            vec!["set", "other.example.com", "--login"],
            Err(RpcErrorCode::NotFound),
        ),
        (
            "set reaches every publication of the host",
            &twice,
            vec!["set", "app.example.com", "--login"],
            Ok(json!([
                ingress("app.example.com", 3000, Some(json!({}))),
                ingress("app.example.com", 3000, Some(json!({}))),
                ingress("other.example.com", 3000, None),
            ])),
        ),
        (
            "rm reaches every publication of the host",
            &twice,
            vec!["rm", "app.example.com"],
            Ok(json!([ingress("other.example.com", 3000, None)])),
        ),
        (
            "rm a host nobody has",
            &open,
            vec!["rm", "other.example.com"],
            Err(RpcErrorCode::NotFound),
        ),
    ];
    for (case, was, argv, expected) in cases {
        assert_eq!(ports_after(was, &argv), expected, "{case}");
    }
}

#[test]
fn a_new_domain_takes_the_login_every_gated_domain_shares_or_asks_on_every_path() {
    let webhook = || Some(json!({"open": ["/webhook/*"]}));
    let gated = copy(json!([ingress("app.example.com", 3000, webhook())]));
    let differing = copy(json!([
        ingress("app.example.com", 3000, webhook()),
        ingress(
            "admin.example.com",
            3000,
            Some(json!({"only": ["/admin/*"]}))
        ),
    ]));
    let bare = api(json!([]));
    let gated_api = api(json!([ingress("api.example.com", 3000, Some(json!({})))]));
    let new = |login| ingress("new.example.com", 3000, login);
    let own = |on: &str| {
        Some(Inherited::Own {
            login: serde_json::from_value(webhook().unwrap()).unwrap(),
            on: ServiceName::parse(on).unwrap(),
        })
    };
    // Each case: what runs, what's staged first, then the add and what it gets.
    let cases: Vec<AddCase<'_>> = vec![
        (
            "the one login there is",
            vec![&gated],
            vec![],
            vec!["add", "web", "new.example.com"],
            new(webhook()),
            Some(Inherited::Shared {
                login: serde_json::from_value(webhook().unwrap()).unwrap(),
                from: IngressHost::parse("app.example.com").unwrap(),
            }),
        ),
        (
            "logins that differ",
            vec![&differing],
            vec![],
            vec!["add", "web", "new.example.com"],
            new(Some(json!({}))),
            Some(Inherited::Differing),
        ),
        (
            "a staged login that differs from the deployed one",
            vec![&gated],
            vec![vec!["set", "app.example.com", "--login-only", "/admin/*"]],
            vec!["add", "web", "new.example.com"],
            new(Some(json!({}))),
            Some(Inherited::Differing),
        ),
        (
            "rm of the only gated domain, then add",
            vec![&gated],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "web", "new.example.com"],
            new(webhook()),
            Some(Inherited::Shared {
                login: serde_json::from_value(webhook().unwrap()).unwrap(),
                from: IngressHost::parse("app.example.com").unwrap(),
            }),
        ),
        (
            "rm then add of the same host",
            vec![&gated],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "web", "app.example.com"],
            ingress("app.example.com", 3000, webhook()),
            own("web"),
        ),
        (
            "a gated host moved to a Service with no domains",
            vec![&gated, &bare],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "api", "app.example.com"],
            ingress("app.example.com", 3000, webhook()),
            own("web"),
        ),
        (
            "a gated host moved to a Service behind another login",
            vec![&gated, &gated_api],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "api", "app.example.com"],
            ingress("app.example.com", 3000, webhook()),
            own("web"),
        ),
        (
            "a gated host moved with --login off",
            vec![&gated, &bare],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "api", "app.example.com", "--login", "off"],
            ingress("app.example.com", 3000, None),
            None,
        ),
        (
            "rm then add --login off",
            vec![&gated],
            vec![vec!["rm", "app.example.com"]],
            vec!["add", "web", "new.example.com", "--login", "off"],
            new(None),
            None,
        ),
    ];
    for (case, runs, before, add, got, taken) in cases {
        let mut patch = patch();
        for argv in &before {
            run(&runs, &mut patch, argv).unwrap();
        }
        let staged = run(&runs, &mut patch, &add).unwrap();
        let was = (runs.iter())
            .find(|copy| add.get(1) == Some(&copy.name.as_str()))
            .unwrap();
        assert_eq!(staged.taken, taken, "{case}");
        let landed =
            super::super::setting::with_staged(&was.to_requested(), &patch, was.service_id);
        let added = (landed.ports.iter())
            .find(|port| matches!(port, PortPublication::Ingress { hostname, .. } if add.get(2) == Some(&hostname.as_str())))
            .unwrap();
        assert_eq!(serde_json::to_value(added).unwrap(), got, "{case}");
    }
}

#[test]
fn a_domain_on_any_running_copy_is_listed_and_found() {
    let old = copy(json!([ingress("app.example.com", 3000, None)]));
    let new = copy(json!([
        ingress("app.example.com", 3000, None),
        ingress("new.example.com", 3000, Some(json!({}))),
    ]));
    let base = Base::of([&old, &new], true);
    let listed: Vec<_> = rows(&held(&base, &patch()), None)
        .into_iter()
        .map(|row| (row.domain.to_string(), row.login))
        .collect();
    assert_eq!(
        listed,
        [
            ("app.example.com".into(), false),
            ("new.example.com".into(), true)
        ]
    );
    // Found on the copy that has it, and refused until the copies agree.
    for argv in [
        vec!["rm", "new.example.com"],
        vec!["set", "new.example.com", "--login", "off"],
    ] {
        assert_eq!(
            run(&[&old, &new], &mut patch(), &argv).err(),
            Some(RpcErrorCode::Conflict),
            "{argv:?}"
        );
    }
    assert_eq!(
        run(
            &[&old, &new],
            &mut patch(),
            &["add", "web", "new.example.com"]
        )
        .err(),
        Some(RpcErrorCode::Conflict),
    );
}

#[test]
fn setting_a_login_twice_stages_one_edit() {
    let web = copy(json!([ingress("app.example.com", 3000, None)]));
    let mut patch = patch();
    for _ in 0..2 {
        run(&[&web], &mut patch, &["set", "app.example.com", "--login"]).unwrap();
    }
    let Some(ServiceChange::Edit { edits, .. }) = patch.services().get(&web.service_id) else {
        panic!("an edit is staged");
    };
    let [Edit::Ports(change)] = &edits[..] else {
        panic!("one ports edit, not {edits:?}");
    };
    assert_eq!(change.from, web.ports);
    assert_eq!(
        serde_json::to_value(&change.to).unwrap(),
        json!([ingress("app.example.com", 3000, Some(json!({})))])
    );
}
