use crate::baton::BatonReceipt;
use crate::baton::Landing;
use crate::baton::MachineIds;
use crate::baton::MirrorAsk;
use crate::baton::Mount;
use crate::baton::Number;
use crate::baton::ServiceBirth;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatonHandRequest {
    pub ask: BatonAsk,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum BatonAsk {
    /// To the giver: pass `number`, which `run` holds after the stop, of the Baton naming
    /// `volume` to `to`, whose Volumes start at the points `successor` names. Answers the
    /// receipt; a resend answers the same one.
    Pass {
        volume: crate::VolumeOrigin,
        number: Number,
        to: crate::MachineId,
        run: crate::DeploymentLogId,
        successor: Vec<Mount<MachineIds>>,
        /// A go-back: `to` still holds the Volumes `successor` names, at their points, so
        /// no point is this Server's own newest.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        back: bool,
        /// The successor's new Container as its create carries it, signed version or rule
        /// included. A pass to another Server that isn't a go-back needs it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signed: Option<Box<crate::EnsureContainerRequest>>,
    },
    /// To the successor: take with `receipt`, then land each Volume the receipt names from
    /// this Server's Mirror slot. A resend answers what the first did.
    Take {
        receipt: BatonReceipt,
        lands: Vec<Landing>,
    },
    Confirm {
        step: Box<crate::authority::Signed<crate::authority::ConfirmationStep>>,
    },
    Retire {
        step: Box<crate::authority::Signed<crate::authority::RetireStep>>,
    },
    Recheck {
        birth: ServiceBirth,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorVolumeRequest {
    pub name: crate::DockerVolumeName,
    pub ask: MirrorAsk,
    /// A person's approval of removing the Mirror, which an Operator's stop or forget
    /// needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<crate::authority::Signed<crate::authority::MirrorStopStep>>,
}
