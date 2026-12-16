use ipnet::Ipv4Net;
use iroh::{EndpointId, SecretKey, Signature};
use ployz_core::{
    MachineId, SealingPublicKey, WaypostPublicKey,
    authority::{
        AuthorityRefusal, JoinApproval, KeySignature, Member, MismatchField, PasskeyApprover,
        Purpose, Signed, SignerKey, TrustedKeys, TrustedPasskey,
        join::{self, JoinAllocation},
    },
    canonical,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    pub(crate) approval: Signed<JoinApproval>,
    confirmation: Signature,
}

impl Grant {
    pub(in crate::machine) fn check_draft(body: &JoinApproval) -> Result<(), AuthorityRefusal> {
        let mut approval = Signed::unsigned(body).map_err(|_| invalid_proof())?;
        // Reserve a Device signature. A passkey's assertion varies by authenticator.
        if let SignerKey::Device(key) = body.signer {
            approval.signatures.push(KeySignature {
                key: key.into(),
                signature: [0; 64],
            });
        }
        Self::reserve_confirmation(approval)
    }

    fn reserve_confirmation(approval: Signed<JoinApproval>) -> Result<(), AuthorityRefusal> {
        // Iroh encodes the confirmation as decimal bytes. Reserve three digits
        // per byte so no confirmation has to be signed before settlement.
        Self {
            approval,
            confirmation: Signature::from_bytes(&[255; Signature::LENGTH]),
        }
        .check_size()
    }

    fn check_size(&self) -> Result<(), AuthorityRefusal> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid_proof())?;
        if bytes.len() > 64 * 1024 {
            return Err(AuthorityRefusal::Malformed {
                purpose: Purpose::Join,
                problem: "the membership proof exceeds Waypost's 64 KiB limit".into(),
            });
        }
        Ok(())
    }

    pub(in crate::machine) fn preflight(
        root: MachineId,
        approval: &Signed<JoinApproval>,
        key: WaypostPublicKey,
    ) -> Result<(), AuthorityRefusal> {
        Self::reserve_confirmation(approval.clone())?;
        Self::witness_message(root, approval, key)?;
        Ok(())
    }

    fn witness_message(
        root: MachineId,
        approval: &Signed<JoinApproval>,
        key: WaypostPublicKey,
    ) -> Result<String, AuthorityRefusal> {
        let body = approval.open()?;
        let issuer = bootstrap_issuer(&body)?;
        if issuer.waypost_key != key {
            return Err(AuthorityRefusal::Mismatch {
                field: MismatchField::BootstrapPeers,
            });
        }

        // These keys check the settled receipt for corruption only. Each observer
        // checks the same signature against its own trust in verify.
        let listed = TrustedKeys::new(
            body.devices.iter().copied(),
            body.passkeys.iter().cloned().map(|passkey| TrustedPasskey {
                passkey,
                approved_by: PasskeyApprover::Unknown,
            }),
            [],
        );
        join::verify_settled(approval, &listed, body.cluster).ok_or_else(invalid_proof)?;
        message(root, approval).ok_or_else(invalid_proof)
    }

    /// Only the admitting Machine may call this, after committing settlement.
    pub(crate) fn witness(
        root: MachineId,
        approval: Signed<JoinApproval>,
        key: &SecretKey,
    ) -> Option<Self> {
        let message =
            Self::witness_message(root, &approval, WaypostPublicKey(*key.public().as_bytes()))
                .ok()?;
        let confirmation = key.sign(message.as_bytes());
        let grant = Self {
            approval,
            confirmation,
        };
        grant.check_size().ok()?;
        Some(grant)
    }

    /// The caller resolves the issuer from its own membership before this check.
    pub(crate) fn verify(
        &self,
        root: MachineId,
        issuer: &Member,
        trusted: &TrustedKeys,
        cluster: SealingPublicKey,
        network: Ipv4Net,
    ) -> Option<JoinAllocation> {
        self.check_size().ok()?;
        EndpointId::from_bytes(&issuer.waypost_key.0)
            .ok()?
            .verify(
                message(root, &self.approval)?.as_bytes(),
                &self.confirmation,
            )
            .ok()?;
        let body = join::verify_settled(&self.approval, trusted, cluster)?;
        (body.network == network && bootstrap_issuer(&body).ok()? == *issuer)
            .then_some(body.machine)
    }
}

fn invalid_proof() -> AuthorityRefusal {
    AuthorityRefusal::Malformed {
        purpose: Purpose::Join,
        problem: "the approval cannot prove a single Server join".into(),
    }
}

fn message(root: MachineId, approval: &Signed<JoinApproval>) -> Option<String> {
    canonical::to_canonical(&("ployz.waypost.join-confirmed.v1", root, approval)).ok()
}

fn bootstrap_issuer(body: &JoinApproval) -> Result<Member, AuthorityRefusal> {
    if !body.network.contains(&Ipv4Net::from(body.machine.subnet))
        || super::directory::binding(&Member::from(&body.machine)).is_none()
    {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::MachineAllocation,
        });
    }
    let invalid = || AuthorityRefusal::Mismatch {
        field: MismatchField::BootstrapPeers,
    };
    let [id] = body.admitting_machines.as_slice() else {
        return Err(invalid());
    };
    let mut entries = body.bootstrap.iter().filter(|pin| pin.id == *id);
    let entry = entries.next().ok_or_else(invalid)?;
    if entries.next().is_some()
        || entry.id == body.machine.id
        || !body.network.contains(&Ipv4Net::from(entry.subnet))
    {
        return Err(invalid());
    }
    let issuer = Member::from(entry);
    super::directory::binding(&issuer).ok_or_else(invalid)?;
    Ok(issuer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        machine::{
            LocalMachineBody, LocalMachineRecord, WaypostSecret, test_support::ApprovingCluster,
        },
        network::WireGuardPrivateKey,
    };
    use ployz_core::{
        WireGuardPublicKey,
        authority::{Signer, StepDigest, StepKind, Timestamp},
    };

    fn fixture() -> (ApprovingCluster, JoinApproval, SecretKey) {
        let mut cluster = ApprovingCluster::new(1);
        let secret = WaypostSecret([2; 32]);
        cluster.admitting.waypost_key = secret.public_key();
        let joiner = LocalMachineRecord::parse(
            LocalMachineBody::Uninitialized {
                id: MachineId::random(),
            },
            WireGuardPrivateKey::generate(),
            WaypostSecret([3; 32]),
        )
        .unwrap();
        let mut body = cluster.approval(&joiner);
        body.issued_at = Timestamp::from_millis(1000).unwrap();
        body.expires_at = body.issued_at.plus(60_000);
        (cluster, body, SecretKey::from_bytes(&secret.0))
    }

    #[test]
    fn a_settled_join_survives_expiry_only_under_its_original_root_and_pins() {
        let (cluster, body, key) = fixture();
        let issuer = Member::from(&cluster.admitting);
        let root = MachineId::random();
        let trusted = TrustedKeys::new([cluster.device()], [], []);
        let approval = Signed::sign(&body, &cluster.signer).unwrap();
        assert!(
            join::verify_signature(&approval, &trusted, body.expires_at.plus(200_000)).is_err()
        );
        let grant = Grant::witness(root, approval, &key).unwrap();
        let wire = serde_json::to_vec(&grant).unwrap();
        let grant: Grant = serde_json::from_slice(&wire).unwrap();
        let sealing = body.cluster;
        let network = body.network;
        let mut changed = issuer.clone();
        changed.public_key = WireGuardPublicKey([12; 32]);
        assert_eq!(
            grant.verify(root, &issuer, &trusted, sealing, network),
            Some(body.machine)
        );
        let unknown = TrustedKeys::default();
        for (root, pin, keys, cluster, net) in [
            (root, &changed, &trusted, sealing, network),
            (MachineId::random(), &issuer, &trusted, sealing, network),
            (root, &issuer, &unknown, sealing, network),
            (
                root,
                &issuer,
                &trusted,
                SealingPublicKey::from_bytes([6; 32]),
                network,
            ),
            (
                root,
                &issuer,
                &trusted,
                sealing,
                "10.0.0.0/8".parse().unwrap(),
            ),
        ] {
            assert!(grant.verify(root, pin, keys, cluster, net).is_none());
        }
    }

    #[test]
    fn confirmation_binds_the_whole_envelope_and_cannot_replace_customer_authority() {
        let (cluster, body, key) = fixture();
        let issuer = Member::from(&cluster.admitting);
        let root = issuer.id;
        let other = Signer::from_seed(&[4; 32]);
        let trusted = TrustedKeys::new([cluster.device(), other.public().into()], [], []);
        let signed = Signed::sign(&body, &cluster.signer).unwrap();
        let mut grant = Grant::witness(root, signed.clone(), &key).unwrap();
        let wrong = Signed::sign(&body, &other).unwrap();
        grant.approval.signatures.extend(wrong.signatures.clone());
        assert!(join::verify_settled(&grant.approval, &trusted, body.cluster).is_some());
        assert!(
            grant
                .verify(root, &issuer, &trusted, body.cluster, body.network)
                .is_none()
        );

        for approval in [wrong, Signed::unsigned(&body).unwrap()] {
            assert!(Grant::witness(root, approval.clone(), &key).is_none());
            let forged = Grant {
                confirmation: key.sign(message(root, &approval).unwrap().as_bytes()),
                approval,
            };
            assert!(
                forged
                    .verify(root, &issuer, &trusted, body.cluster, body.network)
                    .is_none()
            );
        }
        assert!(Grant::witness(root, signed, &SecretKey::from_bytes(&[5; 32])).is_none());
    }

    #[test]
    fn only_a_single_join_step_can_leave_the_admitting_machine() {
        use ployz_core::{
            Namespace, OperationId,
            authority::{
                ProposalApproval, ProposalRef, ProposalStep,
                session::{SessionGrant, SessionTerms},
            },
        };
        let (cluster, mut body, key) = fixture();
        let issuer = Member::from(&cluster.admitting);
        let trusted = TrustedKeys::new([cluster.device()], [], []);
        let operation = OperationId::random();
        body.proposal = Some(ProposalRef {
            operation,
            index: 0,
        });
        let mut plan = ProposalApproval {
            cluster: body.cluster,
            environment: Namespace::system(),
            operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::Join,
                digest: StepDigest::of(&canonical::to_canonical(&body).unwrap()),
            }],
            issued_at: body.issued_at,
            expires_at: body.expires_at,
            signer: body.signer,
        };
        let propose = |plan: &ProposalApproval| {
            Signed::proposed(&body, Signed::sign(plan, &cluster.signer).unwrap()).unwrap()
        };
        let mut step = propose(&plan);
        let grant = Grant::witness(issuer.id, step.clone(), &key).unwrap();
        assert_eq!(
            grant.verify(issuer.id, &issuer, &trusted, body.cluster, body.network),
            Some(body.machine.clone())
        );

        step.session = Some(Box::new(
            Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
                cluster: body.cluster,
                key: cluster.signer.public(),
                issued_at: body.issued_at,
            }))
            .unwrap(),
        ));
        assert!(Grant::witness(issuer.id, step, &key).is_none());
        plan.steps.push(ProposalStep {
            index: 1,
            kind: StepKind::Key,
            digest: StepDigest::of("other"),
        });
        let multi = propose(&plan);
        assert!(join::verify_settled(&multi, &trusted, body.cluster).is_none());
        assert!(Grant::witness(issuer.id, multi, &key).is_none());
    }

    #[test]
    fn a_passkey_can_approve_a_single_join_for_publication() {
        use crate::machine::local_machine::rule_grant::tests::{answer, passkey};
        use ployz_core::{OperationId, authority::ProposalApproval};

        let (cluster, mut body, key) = fixture();
        let issuer = Member::from(&cluster.admitting);
        let passkey = passkey();
        body.devices.clear();
        body.passkeys.push(passkey.passkey.clone());
        let draft = body
            .clone()
            .passkey_step(OperationId::random(), body.issued_at, body.expires_at)
            .unwrap();
        let plan: ProposalApproval = canonical::from_canonical(&draft.bundle).unwrap();
        let plan = Signed::unsigned(&plan).unwrap();
        let assertion = answer(&plan.challenge());
        let answered = plan.answered(assertion);
        let step = canonical::from_canonical(&draft.step).unwrap();
        let approval = Signed::proposed(&step, answered).unwrap();
        let trusted = TrustedKeys::new([], [passkey], []);
        join::verify(
            &approval,
            body.cluster,
            issuer.id,
            &trusted,
            &body.machine,
            body.network,
            body.issued_at,
        )
        .unwrap();
        let grant = Grant::witness(issuer.id, approval, &key).unwrap();
        let wire = serde_json::to_vec(&grant).unwrap();
        let grant: Grant = serde_json::from_slice(&wire).unwrap();
        assert_eq!(
            grant.verify(issuer.id, &issuer, &trusted, body.cluster, body.network),
            Some(body.machine)
        );
    }

    #[test]
    fn oversized_joins_are_refused_before_signing_and_at_publication() {
        let (cluster, mut body, key) = fixture();
        body.devices = vec![cluster.device(); 1024];
        assert!(matches!(
            Grant::check_draft(&body),
            Err(AuthorityRefusal::Malformed { .. })
        ));
        let signed = Signed::sign(&body, &cluster.signer).unwrap();
        assert!(Grant::witness(cluster.admitting.id, signed, &key).is_none());
    }

    #[test]
    fn an_invalid_assignment_cannot_be_witnessed() {
        let (cluster, body, key) = fixture();
        let root = cluster.admitting.id;
        for invalid in [
            JoinApproval {
                machine: JoinAllocation {
                    waypost_key: WaypostPublicKey([0; 32]),
                    ..body.machine.clone()
                },
                ..body.clone()
            },
            JoinApproval {
                machine: JoinAllocation {
                    public_key: WireGuardPublicKey([0; 32]),
                    ..body.machine.clone()
                },
                sealing_recipient: WireGuardPublicKey([0; 32]),
                ..body.clone()
            },
            JoinApproval {
                bootstrap: vec![],
                ..body.clone()
            },
            JoinApproval {
                bootstrap: [body.bootstrap.clone(), body.bootstrap.clone()].concat(),
                ..body.clone()
            },
            JoinApproval {
                admitting_machines: vec![root, root],
                ..body.clone()
            },
            JoinApproval {
                sealing_recipient: WireGuardPublicKey([4; 32]),
                ..body.clone()
            },
            JoinApproval {
                machine: JoinAllocation {
                    subnet: "10.211.1.0/24".parse().unwrap(),
                    ..body.machine
                },
                ..body
            },
        ] {
            assert!(
                Grant::witness(root, Signed::sign(&invalid, &cluster.signer).unwrap(), &key)
                    .is_none()
            );
        }
    }
}
