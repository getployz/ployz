use ployz_core::authority::Timestamp;
use ployz_core::{JoinedServer, MachineSubnet, Region};

fn subnet(text: &str) -> MachineSubnet {
    MachineSubnet::parse(text).unwrap()
}

fn first(servers: &[(&str, Option<&str>)]) -> String {
    first_joined(
        &servers
            .iter()
            .map(|(subnet, label)| (*subnet, None, *label))
            .collect::<Vec<_>>(),
    )
}

fn first_joined(servers: &[(&str, Option<u64>, Option<&str>)]) -> String {
    Region::of_first_server(servers.iter().map(|server| read(*server))).into()
}

fn read<'a>((subnet_, joined, label): (&str, Option<u64>, Option<&'a str>)) -> JoinedServer<'a> {
    JoinedServer::Read {
        subnet: subnet(subnet_),
        joined: joined.map(|millis| Timestamp::from_millis(millis).unwrap()),
        label,
    }
}

#[test]
fn a_region_is_up_to_sixty_three_characters() {
    assert!(Region::parse("a".repeat(63)).is_ok());
    assert!(Region::parse("a".repeat(64)).is_err());
    assert!(Region::parse("").is_err());
    assert_eq!(Region::parse("EU_west.1").unwrap().as_str(), "eu_west.1");
    assert!(Region::parse("eu/west").is_err());
}

#[test]
fn a_new_environment_starts_in_the_first_servers_region() {
    assert_eq!(
        first(&[
            ("10.210.1.0/24", Some("syd")),
            ("10.210.0.0/24", Some("Default")),
        ]),
        "default"
    );
}

#[test]
fn the_first_server_is_the_lowest_subnet_not_the_first_written() {
    assert_eq!(
        first(&[
            ("10.210.10.0/24", Some("later")),
            ("10.210.9.0/24", Some("earlier")),
        ]),
        "earlier"
    );
}

#[test]
fn a_first_server_with_no_region_starts_environments_in_default() {
    assert_eq!(
        first(&[("10.210.0.0/24", None), ("10.210.1.0/24", Some("syd")),]),
        "default"
    );
    assert_eq!(
        first(&[
            ("10.210.0.0/24", Some("eu/west")),
            ("10.210.1.0/24", Some("syd"))
        ]),
        "default"
    );
    assert_eq!(first(&[]), "default");
}

#[test]
fn a_server_that_went_unread_leaves_the_first_of_those_read() {
    let syd = read(("10.210.1.0/24", Some(1_000), Some("syd")));
    assert_eq!(
        String::from(Region::of_first_server([syd, JoinedServer::Unread])),
        "syd"
    );
}

#[test]
fn a_reused_subnet_does_not_make_the_newest_server_first() {
    assert_eq!(
        first_joined(&[
            ("10.210.0.0/24", Some(2_000), Some("default")),
            ("10.210.1.0/24", Some(1_000), Some("syd")),
        ]),
        "syd",
        "the Server on the freed lowest subnet was approved after the one on the next"
    );
}

#[test]
fn a_server_with_no_recorded_join_comes_before_those_that_have_one() {
    assert_eq!(
        first_joined(&[
            ("10.210.0.0/24", Some(2_000), Some("later")),
            ("10.210.5.0/24", None, Some("founder")),
        ]),
        "founder"
    );
}

#[test]
fn servers_joined_at_the_same_time_are_told_apart_by_subnet() {
    assert_eq!(
        first_joined(&[
            ("10.210.4.0/24", Some(1_000), Some("b")),
            ("10.210.3.0/24", Some(1_000), Some("a")),
        ]),
        "a"
    );
}
