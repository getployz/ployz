//! The Servers of the credential's Organization as Cloud sees them: the Management
//! Capability it holds on each, what forgetting them lets go of, and Cloud's removal of
//! one.

use std::{collections::BTreeMap, net::IpAddr};

use ployz_core::MachineId;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use super::{
    calls::{cli_answer, refusable_operation},
    credential::Credential,
    reply::{StoreCallError, answer, refusal},
};
use crate::cloud::http::{self, Effect};

/// This credential's own Management Capability on each Server Cloud could reach.
#[derive(Debug, Deserialize)]
pub struct ServerAccess {
    pub connections: Vec<crate::context::Connection>,
    /// Servers that didn't answer Cloud's provisioning of a holder now.
    pub unreachable: Vec<MachineId>,
    /// Servers Cloud couldn't provision a holder on for another reason, such as their own refusal.
    #[serde(default)]
    pub refused: Vec<RefusedServer>,
    /// The names enrollment gave the Organization's Servers, where Cloud holds one.
    #[serde(default, deserialize_with = "text_names")]
    pub names: BTreeMap<MachineId, String>,
    #[serde(
        default,
        rename = "addresses",
        deserialize_with = "lenient_address_hints"
    )]
    pub address_hints: BTreeMap<MachineId, Vec<IpAddr>>,
}

/// A Server that gave Cloud no holder for a reason other than silence, with that reason.
#[derive(Debug, Deserialize)]
pub struct RefusedServer {
    pub machine_id: MachineId,
    pub message: String,
}

/// Names are display only: an entry that is not a Machine ID and a string is dropped, so
/// that Server shows by its id and the reply's connections still dial.
fn text_names<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<MachineId, String>, D::Error> {
    let serde_json::Value::Object(names) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(BTreeMap::new());
    };
    Ok(names
        .into_iter()
        .filter_map(|(id, name)| Some((MachineId::parse(id).ok()?, name.as_str()?.to_owned())))
        .collect())
}

fn lenient_address_hints<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<MachineId, Vec<IpAddr>>, D::Error> {
    let serde_json::Value::Object(addresses) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(BTreeMap::new());
    };
    Ok(addresses
        .into_iter()
        .filter_map(|(id, addresses)| {
            let addresses = addresses
                .as_array()?
                .iter()
                .filter_map(|address| address.as_str()?.parse().ok())
                .collect();
            Some((MachineId::parse(id).ok()?, addresses))
        })
        .collect())
}

/// This credential's own Management Capability on each Server of its Organization; Cloud
/// provisions a missing one, including on Servers enrolled after login. Cloud hands a
/// stored one over without trying it; `check_holders` has Cloud try each first and
/// replace any its Server says was cleared.
///
/// # Errors
///
/// Returns Cloud's refusal when the credential's user is not an owner or admin, or a
/// Cloud failure.
pub async fn server_access(
    credential: &Credential,
    check_holders: bool,
) -> Result<ServerAccess, StoreCallError> {
    ask_server_access(
        credential,
        check_holders.then(|| serde_json::json!({ "check_holders": true })),
    )
    .await
}

/// [`server_access`] for a command that acts through one entry, such as a join's
/// approval: Cloud hands over the first Server that answers it rather than trying each,
/// so the ask costs one Server's dial however many the Organization has.
///
/// # Errors
///
/// As [`server_access`].
pub async fn entry_access(
    credential: &Credential,
    check_holders: bool,
) -> Result<ServerAccess, StoreCallError> {
    ask_server_access(
        credential,
        Some(serde_json::json!({ "check_holders": check_holders, "entry": true })),
    )
    .await
}

async fn ask_server_access(
    credential: &Credential,
    body: Option<serde_json::Value>,
) -> Result<ServerAccess, StoreCallError> {
    let url = format!("{}/api/cli/server-access", credential.cloud());
    let request = http::request(credential, Method::POST, &url, body.as_ref())?;
    let reply = http::exchange(credential.cloud(), request, Effect::Read).await?;
    if reply.status == StatusCode::FORBIDDEN
        && let Some(refused) = refusal(&reply.body)
    {
        return Err(StoreCallError::Refused(refused));
    }
    Ok(answer(credential, reply.status, &reply.body)?)
}

/// Why a Server didn't count as reachable when Cloud tried it. One that answered
/// refuses the whole forget, so it never appears here.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Cloud tried and it didn't answer in time.
    DidntAnswer,
    /// Cloud holds no connection to try, such as a founder that never published one.
    NoConnection,
}

/// One Server of the Organization as Cloud found it when it tried. Its name is the
/// one enrollment assigned, else its ID.
#[derive(Debug, Serialize, Deserialize)]
pub struct ObservedServer {
    pub id: MachineId,
    pub name: String,
    pub reach: Reach,
}

/// What forgetting the Organization's Servers lets go of: each Server with what Cloud
/// observed of it.
#[derive(Debug, Serialize, Deserialize)]
pub struct ForgetCheck {
    pub organization: String,
    pub servers: Vec<ObservedServer>,
}

/// What forgetting the Organization's Servers let go of.
#[derive(Debug, Serialize, Deserialize)]
pub struct ServersForgotten {
    #[serde(flatten)]
    pub check: ForgetCheck,
}

/// What forgetting the credential's Organization's Servers would let go of. Cloud
/// tries each Server first.
///
/// # Errors
///
/// Returns Cloud's refusal (`conflict` while a Server answers or one is still
/// joining, `forbidden` for a member who isn't an owner or admin), or a Cloud failure.
pub async fn check_forget_servers(credential: &Credential) -> Result<ForgetCheck, StoreCallError> {
    refusable_operation(credential, Method::GET, "forget-servers", None).await
}

/// Forget the Servers of the credential's Organization, named `organization`: Cloud
/// tries each again and forgets them only when none answers and nothing changed.
///
/// # Errors
///
/// As [`check_forget_servers`], `invalid_argument` for another Organization than the
/// credential's.
pub async fn forget_servers(
    credential: &Credential,
    organization: &str,
    approval: Option<&str>,
) -> Result<ServersForgotten, StoreCallError> {
    let body = serde_json::json!({ "organization": organization });
    cli_answer(credential, Method::POST, "forget-servers", &body, approval).await
}

#[derive(Deserialize)]
struct Departed {
    dropped: bool,
}

pub async fn drop_departed_row(
    credential: &Credential,
    machine: &MachineId,
) -> Result<bool, StoreCallError> {
    let departed: Departed = cli_answer(
        credential,
        Method::POST,
        &format!("servers/{machine}/departed"),
        &serde_json::json!({}),
        None,
    )
    .await?;
    Ok(departed.dropped)
}

pub type DeviceApproval = ployz_core::authority::Signed<ployz_core::authority::RemovalApproval>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::account::testing::{fake_cloud, token};

    #[test]
    fn a_name_that_is_not_text_costs_only_that_name() {
        let (held, odd, gone) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
        let access: ServerAccess = serde_json::from_value(serde_json::json!({
            "connections": [{ "machine_id": held, "unix": "/run/ployz.sock" }],
            "unreachable": [odd, gone],
            "names": { held.clone(): "web-1", odd: null, gone: 7, "not-an-id": "web-9" },
        }))
        .unwrap();

        assert_eq!(access.connections.len(), 1);
        assert_eq!(access.unreachable.len(), 2);
        assert_eq!(
            access.names,
            BTreeMap::from([(MachineId::parse(held).unwrap(), "web-1".to_owned())])
        );
    }

    #[test]
    fn names_that_are_not_an_object_leave_every_server_by_id() {
        let access: ServerAccess = serde_json::from_value(serde_json::json!({
            "connections": [],
            "unreachable": [],
            "names": null,
        }))
        .unwrap();

        assert!(access.names.is_empty());
    }

    #[test]
    fn an_address_that_does_not_parse_still_leaves_the_connections_to_dial() {
        let held = "a".repeat(32);
        let access: ServerAccess = serde_json::from_value(serde_json::json!({
            "connections": [{ "machine_id": held, "tcp": "127.0.0.1:1" }],
            "unreachable": [],
            "addresses": { held.clone(): ["203.0.113.7", "not-an-ip", 7], "x": ["192.0.2.1"] },
        }))
        .unwrap();

        assert_eq!(access.connections.len(), 1);
        assert_eq!(
            access.address_hints,
            BTreeMap::from([(
                MachineId::parse(held).unwrap(),
                vec!["203.0.113.7".parse::<IpAddr>().unwrap()]
            )])
        );
    }

    #[tokio::test]
    async fn a_forget_check_waits_past_the_cluster_time_cloud_may_spend_on_it() {
        // Cloud tries every Server at once: a connect (10s), then its name (2s).
        let answers_after = std::time::Duration::from_secs(12) + std::time::Duration::from_secs(5);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud = format!("http://{}", listener.local_addr().unwrap());
        let id = "a".repeat(32);
        let reply = serde_json::json!({
            "organization": "acme",
            "servers": [{ "id": id, "name": "web-1", "reach": "didnt_answer" }],
        })
        .to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            let read = tokio::io::AsyncReadExt::read(&mut stream, &mut request)
                .await
                .unwrap();
            assert!(
                request
                    .get(..read)
                    .unwrap()
                    .starts_with(b"GET /api/cli/forget-servers ")
            );
            tokio::time::pause();
            tokio::time::sleep(answers_after).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
            tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes())
                .await
                .unwrap();
        });

        let check = check_forget_servers(&token(&cloud)).await.unwrap();
        assert_eq!(check.organization, "acme");
        let [server] = check.servers.as_slice() else {
            panic!("{:?}", check.servers)
        };
        assert_eq!(server.id, MachineId::parse(id).unwrap());
        assert_eq!(server.reach, Reach::DidntAnswer);
    }

    #[tokio::test]
    async fn server_access_reads_dialable_connections() {
        let capability = format!("ployz1:{}", "A".repeat(86));
        let reply = serde_json::json!({
            "connections": [{ "machine_id": "a".repeat(32), "management": capability }],
            "unreachable": ["b".repeat(32)],
        });
        let cloud = fake_cloud(move |route, _| match route {
            "POST /api/cli/server-access" => (200, reply.clone()),
            other => panic!("unexpected {other}"),
        });
        let access = server_access(&token(&cloud), false).await.unwrap();
        assert_eq!(access.connections.len(), 1);
        assert_eq!(
            access.unreachable,
            [MachineId::parse("b".repeat(32)).unwrap()]
        );
        assert!(!format!("{access:?}").contains(&capability));
    }

    #[tokio::test]
    async fn server_access_asks_cloud_to_check_holders_only_when_told() {
        let cloud = fake_cloud(|route, body| match route {
            "POST /api/cli/server-access" => {
                let checked = body.contains(r#""check_holders":true"#);
                let unreachable = if checked {
                    vec!["c".repeat(32)]
                } else {
                    Vec::new()
                };
                (
                    200,
                    serde_json::json!({ "connections": [], "unreachable": unreachable }),
                )
            }
            other => panic!("unexpected {other}"),
        });
        let credential = token(&cloud);
        assert!(
            server_access(&credential, false)
                .await
                .unwrap()
                .unreachable
                .is_empty()
        );
        assert_eq!(
            server_access(&credential, true).await.unwrap().unreachable,
            [MachineId::parse("c".repeat(32)).unwrap()]
        );
    }
}
