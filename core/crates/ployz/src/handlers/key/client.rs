//! `ployz key add --visitor KEY` and `--browser KEY`: this computer's Device trusts a key that
//! only connects, on every Server, until it expires. It signs nothing. `ployz key rm KEY`
//! removes one for good.

use clap::ArgMatches;
use ployz_core::authority::{ClientAccess, ClientScope, KeyChange, KeyRef, NewKey, Timestamp};
use ployz_core::{ClientKey, KeyStepRequest, MachineTarget, op};

use super::members::{Bundle, Roster};
use super::{Error, answered, context, results};
use crate::cluster::Call;
use crate::device::{DeviceSigning, key};
use crate::handlers::{config_path, route, runtime};
use crate::ui;

pub(super) fn typed(leaf: &ArgMatches) -> Option<Result<(ClientKey, ClientAccess), Error>> {
    let (typed, access) = match (
        leaf.get_one::<String>("visitor"),
        leaf.get_one::<String>("browser"),
    ) {
        (Some(typed), _) => (typed, ClientAccess::Visitor),
        (None, Some(typed)) => (
            typed,
            ClientAccess::Browser {
                scope: ClientScope::Operator,
            },
        ),
        (None, None) => return None,
    };
    Some(
        ClientKey::parse(typed)
            .map(|key| (key, access))
            .map_err(Error::from),
    )
}

/// How long a key is trusted for: its kind's whole lifetime, less the clock skew a Server
/// whose clock runs behind this computer's would otherwise refuse.
fn lifetime_millis(access: ClientAccess) -> u64 {
    access.max_lifetime_millis() - ployz_core::authority::validity::CLOCK_SKEW_MILLIS
}

/// What the person approves, in full: the key, what it may call, for how long and where.
/// A trust command a breached Cloud tampered with, such as one that drops `--visitor`,
/// reads differently here.
fn grant(key: ClientKey, access: ClientAccess, servers: &[&str]) -> String {
    let minutes = lifetime_millis(access) / 60_000;
    let lasts = if minutes >= 24 * 60 {
        format!("{} days", minutes / (24 * 60))
    } else {
        format!("{minutes} minutes")
    };
    let may = match access.scope() {
        ClientScope::ReadOnly => {
            "read-only access: it reads Services, Servers, Volumes and logs, and changes nothing"
        }
        ClientScope::Operator => {
            "Operator access: it drives deploys you sign, but never execs, tunnels, reads opened secrets or changes keys"
        }
    };
    format!(
        "Key {key} gets {may}. It signs nothing. It lasts {lasts} on {}.",
        servers.join(", ")
    )
}

pub(super) fn add(
    root: &ArgMatches,
    (key, access): (ClientKey, ClientAccess),
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let leaf = crate::handlers::leaf_matches(root);
    runtime()?.block_on(async {
        let signing = signing(leaf)?;
        let mut client = route::connect_full(leaf, context(leaf)).await?;
        let roster = Roster::read(&mut client).await?;
        let names: Vec<&str> = roster
            .members
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        ui::note(grant(key, access, &names));
        if !leaf.get_flag("yes") {
            ui::confirm(
                &format!("Trust {} key {key}?", access.name()),
                |why| {
                    Error::coded(
                        ployz_core::RpcErrorCode::ConfirmationRequired,
                        format!("Trusting key {key} needs your yes, and {why}. Nothing changed."),
                    )
                    .hint(crate::cli::Rerun::again(root).switch("yes"))
                },
                "Nothing trusted.",
            )?;
        }
        let expires_at = Timestamp::now().plus(lifetime_millis(access));
        let trust = KeyChange::Trust {
            key: Box::new(NewKey::Client {
                key,
                access,
                expires_at,
            }),
            members: roster.members.iter().map(|member| member.key).collect(),
            prior: None,
        };
        let bundle = Bundle::sign(&signing, roster.cluster()?, vec![trust])?;
        let (sent, missed) = bundle.send(&client, &roster.reach).await;
        let mut gaps = roster.gaps;
        gaps.extend(&missed.failures, &missed.omitted);
        let servers = answered(&roster.reach, sent);
        let until = chrono::DateTime::from_timestamp_millis(
            i64::try_from(expires_at.as_millis()).unwrap_or(i64::MAX),
        )
        .map_or_else(String::new, |at| at.format("%-d %b %Y %H:%M UTC").to_string());
        out.fanout("servers", &servers, &gaps, || {
            ui::rows(&results(&servers));
            if servers.is_empty() {
                return;
            }
            ui::note(match access {
                ClientAccess::Visitor => {
                    format!("Key {key} reads your servers until {until}. It changes nothing.")
                }
                ClientAccess::Browser { .. } => format!(
                    "Key {key} drives deploys you sign on your servers until {until}. It never execs, tunnels or reads opened secrets."
                ),
            });
        })
        .map_err(Into::into)
    })
}

/// Remove the browser or visitor key `key` for good on every Server, whether or not it holds
/// it, so a trust that reaches a Server later is refused there too.
pub(super) fn remove(
    leaf: &ArgMatches,
    key: ClientKey,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    runtime()?.block_on(async {
        let signing = signing(leaf)?;
        let mut client = route::connect_full(leaf, context(leaf)).await?;
        let roster = Roster::read(&mut client).await?;
        let removal = KeyChange::Remove {
            key: KeyRef::Client { key },
        };
        let step = Bundle::sign(&signing, roster.cluster()?, vec![removal])?
            .into_steps()
            .pop()
            .expect("one step was signed");
        let (removed, unread) = roster
            .reach
            .fan_out(|machine_id| {
                let client = client.clone();
                let step = step.clone();
                async move {
                    client
                        .call_shared::<op::KeyStep>(
                            KeyStepRequest { step },
                            Call::once().to(&MachineTarget::from(&machine_id)),
                        )
                        .await
                        .map_err(crate::connect::rpc_error)
                        .map(Some)
                }
            })
            .await;
        let servers = answered(&roster.reach, removed);
        let gaps = roster.reach.named(unread);
        out.fanout("servers", &servers, &gaps, || ui::rows(&results(&servers)))
            .map_err(Into::into)
    })
}

fn signing(leaf: &ArgMatches) -> Result<DeviceSigning, Error> {
    DeviceSigning::load(&key::path(&config_path(leaf)?))?.ok_or_else(|| {
        Error::conflict("Trusting a browser or visitor key needs this computer's approved device. Nothing changed.")
            .hint(crate::handlers::device::request_hint())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_names_what_each_kind_of_key_may_do_and_for_how_long() {
        let key = ClientKey::from_bytes([7; 32]);
        let servers = ["a", "b"];
        let visitor = grant(key, ClientAccess::Visitor, &servers);
        assert!(visitor.contains("read-only access"), "{visitor}");
        assert!(visitor.contains("29 days on a, b"), "{visitor}");
        assert!(!visitor.contains("Operator"), "{visitor}");
        let browser = grant(
            key,
            ClientAccess::Browser {
                scope: ClientScope::Operator,
            },
            &servers,
        );
        assert!(browser.contains("Operator access"), "{browser}");
        assert!(browser.contains("13 minutes on a, b"), "{browser}");
        assert!(browser.contains(&key.to_string()), "{browser}");
    }
}
