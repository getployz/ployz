use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use ployz_core::{RpcError, RpcErrorCode};
use ployz_store::Deploy;
use rmcp::RoleServer;
use rmcp::model::{ElicitRequestParams, ElicitationAction, ElicitationSchema, ProtocolVersion};
use rmcp::service::{ElicitationMode, Peer, RequestContext};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::super::deploy::approve::{self, Consent, DeviceApproval};
use super::super::{Error, leaf_matches};

#[derive(Clone)]
pub(super) enum Form {
    Inline(Peer<RoleServer>),
    Returned { accepted: Option<String> },
    Never,
}

impl Form {
    pub(super) fn of(context: &RequestContext<RoleServer>, accepted: Option<String>) -> Self {
        let returns = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        if returns {
            let forms = (context.client_capabilities())
                .and_then(|capabilities| capabilities.elicitation)
                .is_some_and(|elicitation| elicitation.form.is_some() || elicitation.url.is_none());
            return match forms {
                true => Self::Returned { accepted },
                false => Self::Never,
            };
        }
        match (context.peer.supported_elicitation_modes()).contains(&ElicitationMode::Form) {
            true => Self::Inline(context.peer.clone()),
            false => Self::Never,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Asked {
    pub(super) form: String,
}

pub(super) fn named(form: &str) -> String {
    hex::encode(Sha256::digest(form))
}

pub(super) fn schema() -> ElicitationSchema {
    ElicitationSchema::new(BTreeMap::new())
}

pub(super) enum SentBy {
    Person,
    Agent,
}

pub(super) enum Signed {
    Deploy { deploy: Box<Deploy>, by: SentBy },
    Unsigned,
    Refused(RpcError),
    Ask(String),
}

enum Said {
    Nothing,
    Yes,
    No,
    Ask(String),
    Cannot,
}

pub(super) async fn deploy(
    config: PathBuf,
    mut deploy: Deploy,
    form: Form,
    until: Option<Instant>,
) -> Signed {
    let handle = tokio::runtime::Handle::current();
    let asked = deploy.clone();
    let prunes = deploy.services.is_empty() && !deploy.no_prune;
    let ran = tokio::task::spawn_blocking(move || {
        let said = RefCell::new(Said::Nothing);
        let ask = |lines: &[String]| {
            let mut message = lines.join("\n");
            if prunes {
                message.push_str("\nAlso removes any other service running in this environment.");
            }
            let answer = match &form {
                Form::Never => Said::Cannot,
                Form::Returned { accepted } => {
                    match accepted.as_deref() == Some(&named(&message)) {
                        true => Said::Yes,
                        false => Said::Ask(message),
                    }
                }
                Form::Inline(peer) => {
                    let params = ElicitRequestParams::FormElicitationParams {
                        meta: None,
                        message,
                        requested_schema: schema(),
                    };
                    let timeout =
                        until.map(|until| until.saturating_duration_since(Instant::now()));
                    match handle.block_on(peer.create_elicitation_with_timeout(params, timeout)) {
                        Ok(answer) if answer.action == ElicitationAction::Accept => Said::Yes,
                        Ok(_) => Said::No,
                        Err(_) => Said::Cannot,
                    }
                }
            };
            let yes = matches!(answer, Said::Yes);
            *said.borrow_mut() = answer;
            match yes {
                true => Ok(()),
                false => Err(Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    "This deploy needs a person's yes. Nothing deployed.",
                )),
            }
        };
        let signed = signing(config, &asked, &ask);
        (signed, said.into_inner())
    })
    .await;
    let (signed, said) = match ran {
        Ok(ran) => ran,
        Err(error) => {
            return Signed::Refused(RpcError::new(RpcErrorCode::Internal, error.to_string()));
        }
    };
    match (signed, said) {
        (Ok(Some(device)), said) => {
            deploy.version = deploy.version.or(Some(device.version));
            deploy.versions = device.versions;
            deploy.rule = device.rule.map(Box::new);
            deploy.selected = device.selected;
            Signed::Deploy {
                deploy: Box::new(deploy),
                by: match said {
                    Said::Yes => SentBy::Person,
                    Said::Nothing | Said::No | Said::Ask(_) | Said::Cannot => SentBy::Agent,
                },
            }
        }
        (Ok(None), _) | (Err(_), Said::Cannot) => Signed::Unsigned,
        (Err(_), Said::No) => Signed::Refused(RpcError::forbidden(
            "The person declined this deploy. Nothing deployed.",
        )),
        (Err(_), Said::Ask(form)) => Signed::Ask(form),
        (Err(error), Said::Nothing | Said::Yes) => {
            let refusal = error.report();
            match refusal.code == RpcErrorCode::ConfirmationRequired {
                true => Signed::Unsigned,
                false => Signed::Refused(refusal),
            }
        }
    }
}

fn signing(
    config: PathBuf,
    deploy: &Deploy,
    form: &dyn Fn(&[String]) -> Result<(), Error>,
) -> Result<Option<DeviceApproval>, Error> {
    let args: [OsString; 4] = [
        "ployz".into(),
        "deploy".into(),
        "--ployz-config".into(),
        config.into(),
    ];
    let root = crate::cli::compiled()
        .try_get_matches_from(args)
        .map_err(Error::command)?;
    let store = super::super::store::store(&root)?;
    approve::signed(
        leaf_matches(&root),
        &store,
        (&deploy.environment, &deploy.services),
        (&[], &deploy.at),
        Consent::Form(form),
    )
}
