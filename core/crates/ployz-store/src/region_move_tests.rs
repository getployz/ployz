//! The cases of the dashboard's `server-move.test.ts`, on the same Servers and Environments.

use std::collections::BTreeMap;

use ployz_core::{MachineId, Namespace, Region, ServiceName};

use super::{Leaving, NextDeploy, RegionMove, Seat};
use crate::OwnedNamespace;
use crate::id::{EnvironmentName, ProjectName};

fn id(n: char) -> MachineId {
    MachineId::parse(n.to_string().repeat(32)).unwrap()
}

fn region(key: &str) -> Region {
    Region::parse(key).unwrap()
}

fn seat(n: char, name: &'static str, key: &str) -> Seat<'static> {
    Seat {
        id: id(n),
        name,
        region: region(key),
        takes_services: true,
    }
}

fn closed(n: char, name: &'static str, key: &str) -> Seat<'static> {
    Seat {
        takes_services: false,
        ..seat(n, name, key)
    }
}

fn servers() -> Vec<Seat<'static>> {
    vec![
        seat('1', "np1-vm-1", "default"),
        seat('2', "np1-vm-2", "default"),
        seat('3', "fsn-1", "FSN"),
        seat('4', "fsn-2", "fsn"),
        closed('5', "fsn-builder", "fsn"),
    ]
}

fn owner(project: &str, environment: &str, key: Option<&str>) -> OwnedNamespace {
    OwnedNamespace {
        namespace: Namespace::parse(format!("{project}-{environment}")).unwrap(),
        project: ProjectName::parse(project).unwrap(),
        environment: EnvironmentName::parse(environment).unwrap(),
        region: key.map(region),
        unread: false,
        replica_regions: BTreeMap::new(),
    }
}

fn counting(project: &str, service: &str, keys: &[&str]) -> OwnedNamespace {
    OwnedNamespace {
        replica_regions: [(
            ServiceName::parse(service).unwrap(),
            keys.iter().map(|key| region(key)).collect(),
        )]
        .into(),
        ..owner(project, "production", None)
    }
}

fn owned() -> Vec<OwnedNamespace> {
    vec![
        owner("shop", "production", Some("default")),
        owner("blog", "production", Some("fsn")),
        owner("lab", "production", None),
    ]
}

fn running(identities: &[&str]) -> Vec<(Namespace, ServiceName)> {
    identities
        .iter()
        .map(|identity| {
            let (namespace, name) = identity.split_once('/').unwrap();
            (
                Namespace::parse(namespace).unwrap(),
                ServiceName::parse(name).unwrap(),
            )
        })
        .collect()
}

fn plan(
    server: char,
    to: &str,
    services: &[(Namespace, ServiceName)],
    owned: &[OwnedNamespace],
    seats: &[Seat<'_>],
) -> RegionMove {
    RegionMove::plan(
        id(server),
        &region(to),
        services.iter().map(|(namespace, name)| (namespace, name)),
        owned,
        seats,
    )
}

fn moves(service: &str, environment: &str, to: &[&str], keys: &[&str]) -> Leaving {
    Leaving {
        service: ServiceName::parse(service).unwrap(),
        environment: environment.to_owned(),
        next: NextDeploy::Moves {
            to: to.iter().map(|name| (*name).to_owned()).collect(),
            regions: keys.iter().map(|key| region(key)).collect(),
        },
    }
}

fn waits(service: &str, environment: &str, keys: &[&str]) -> Leaving {
    Leaving {
        service: ServiceName::parse(service).unwrap(),
        environment: environment.to_owned(),
        next: NextDeploy::Waits {
            regions: keys.iter().map(|key| region(key)).collect(),
        },
    }
}

fn names(planned: &RegionMove) -> Vec<&str> {
    planned
        .leaving
        .iter()
        .map(|row| row.service.as_str())
        .collect()
}

fn one_region(service: &str, key: &str) -> OwnedNamespace {
    let mut owned = owner(service, "production", Some(key));
    owned.namespace = Namespace::parse(format!("{service}-production")).unwrap();
    owned
}

/// Services each in their own Environment named for them, in the region given.
fn spread(rows: &[(&str, &str)]) -> (Vec<(Namespace, ServiceName)>, Vec<OwnedNamespace>) {
    let services = rows
        .iter()
        .map(|(service, _)| format!("{service}-production/{service}"))
        .collect::<Vec<_>>();
    let services = running(&services.iter().map(String::as_str).collect::<Vec<_>>());
    let owned = rows
        .iter()
        .map(|(service, key)| one_region(service, key))
        .collect();
    (services, owned)
}

#[test]
fn a_service_no_environment_owns_never_leaves() {
    let stray = running(&["old-production/web"]);
    assert_eq!(
        plan('2', "syd", &stray, &owned(), &servers()),
        RegionMove::default()
    );
}

#[test]
fn a_service_whose_environment_names_no_region_moves_as_one_in_default() {
    let cron = running(&["lab-production/cron"]);
    assert_eq!(
        plan('2', "syd", &cron, &owned(), &servers()).leaving,
        vec![moves("cron", "lab/production", &["np1-vm-1"], &["default"])]
    );
}

#[test]
fn a_server_with_no_region_is_in_default() {
    let (web, owned) = spread(&[("web", "default")]);
    let unlabelled = [
        Seat {
            region: Region::default(),
            ..seat('1', "np1-vm-1", "default")
        },
        seat('2', "np1-vm-2", "default"),
    ];
    assert_eq!(
        plan('2', "syd", &web, &owned, &unlabelled).leaving,
        vec![moves("web", "web/production", &["np1-vm-1"], &["default"])]
    );
}

#[test]
fn lists_what_runs_in_another_region_with_the_servers_there_that_take_services() {
    let (services, owned) = spread(&[
        ("web", "default"),
        ("postgres", "DEFAULT"),
        ("api", "fsn"),
        ("cron", "syd"),
    ]);
    assert_eq!(
        plan('2', "syd", &services, &owned, &servers()).leaving,
        vec![
            moves("web", "web/production", &["np1-vm-1"], &["default"]),
            moves(
                "postgres",
                "postgres/production",
                &["np1-vm-1"],
                &["default"]
            ),
            moves("api", "api/production", &["fsn-1", "fsn-2"], &["fsn"]),
        ]
    );
}

#[test]
fn a_service_waits_when_no_server_is_in_its_region() {
    let (services, owned) = spread(&[("web", "default"), ("cron", "syd")]);
    assert_eq!(
        plan('2', "lhr", &services, &owned, &servers()).leaving,
        vec![
            moves("web", "web/production", &["np1-vm-1"], &["default"]),
            waits("cron", "cron/production", &["syd"]),
        ]
    );
}

#[test]
fn a_services_own_replica_regions_win_over_its_environments() {
    let mut shop = counting("shop", "web", &["fsn", "lhr"]);
    shop.region = Some(region("default"));
    let sets = [shop, counting("lab", "cron", &["fsn"])];
    let services = running(&[
        "shop-production/web",
        "shop-production/db",
        "lab-production/cron",
    ]);
    let mut seats = servers();
    seats.push(seat('7', "lhr-1", "lhr"));
    let to = |planned: RegionMove| -> Vec<(String, Vec<String>)> {
        planned
            .leaving
            .into_iter()
            .map(|row| match row.next {
                NextDeploy::Moves { to, .. } => (row.service.to_string(), to),
                NextDeploy::Waits { .. } => (row.service.to_string(), Vec::new()),
            })
            .collect()
    };
    let listed = |rows: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
        rows.iter()
            .map(|(name, to)| {
                (
                    (*name).to_owned(),
                    to.iter().map(|each| (*each).to_owned()).collect(),
                )
            })
            .collect()
    };
    assert_eq!(
        to(plan('2', "syd", &services, &sets, &seats)),
        listed(&[
            ("web", &["fsn-1", "fsn-2", "lhr-1"]),
            ("db", &["np1-vm-1"]),
            ("cron", &["fsn-1", "fsn-2"]),
        ])
    );
    assert_eq!(
        names(&plan('2', "FSN", &services, &sets, &servers())),
        ["db"]
    );
}

#[test]
fn a_service_counting_replicas_in_the_region_left_and_the_one_joined_keeps_the_one_left() {
    let counted = [counting("shop", "web", &["default", "syd"])];
    let web = running(&["shop-production/web"]);
    assert_eq!(
        plan('2', "syd", &web, &counted, &servers()).leaving,
        vec![moves("web", "shop/production", &["np1-vm-1"], &["default"])]
    );
    let alone = [seat('1', "np1-vm-1", "default"), seat('9', "syd-1", "syd")];
    assert_eq!(
        plan('1', "syd", &web, &counted, &alone).leaving,
        vec![waits("web", "shop/production", &["default"])]
    );
    assert_eq!(
        plan('1', "syd", &web, &counted, &alone[..1]).leaving,
        vec![waits("web", "shop/production", &["default"])]
    );
    assert_eq!(
        names(&plan('2', "SYD", &web, &counted, &servers())),
        ["web"]
    );
    let apart = [counting("shop", "web", &["default", "lhr"])];
    assert_eq!(
        plan('2', "syd", &web, &apart, &servers()).leaving,
        vec![waits("web", "shop/production", &["lhr"])]
    );
    assert!(plan('2', "default", &web, &counted, &servers()).is_empty());
    assert!(plan('3', "syd", &web, &counted, &servers()).is_empty());
    assert!(plan('3', "default", &web, &counted, &servers()).is_empty());
}

#[test]
fn an_offline_server_is_no_place_a_service_can_go() {
    let (web, owned) = spread(&[("web", "default")]);
    let down = [
        closed('1', "np1-vm-1", "default"),
        seat('2', "np1-vm-2", "default"),
        seat('6', "np1-vm-3", "default"),
    ];
    assert_eq!(
        plan('2', "syd", &web, &owned, &down).leaving,
        vec![moves("web", "web/production", &["np1-vm-3"], &["default"])]
    );
    assert_eq!(
        plan('2', "syd", &web, &owned, &down[..2]).leaving,
        vec![waits("web", "web/production", &["default"])]
    );
}

#[test]
fn names_the_environments_it_could_not_read_which_leave_nothing_to_compute() {
    let mut shop = owner("shop", "production", None);
    shop.unread = true;
    let services = running(&["shop-production/web", "blog-production/api"]);
    let planned = plan(
        '3',
        "syd",
        &services,
        &[shop, owner("blog", "production", Some("fsn"))],
        &servers(),
    );
    assert_eq!(planned.unread, ["shop/production"]);
    assert_eq!(names(&planned), ["api"]);
    let read = plan(
        '3',
        "syd",
        &running(&["blog-production/api"]),
        &owned(),
        &servers(),
    );
    assert!(read.unread.is_empty());
}
