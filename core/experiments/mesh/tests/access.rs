//! A disposable founder uses Ployz's actual key approval, removal and persistent Machine record.
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey, endpoint::presets};
use ployz_core::{
    AdvertisedEndpoint, ClientKey, DeviceKey, EnrollAs, EnrollRequest, KeyStepRequest, MachineName,
    ManagementScope, OperationId, SealingPublicKey, SetDeviceRequest,
    authority::{
        KeyMember, KeyStep, Passkey, PasskeyAccount, PasskeyApprover, PasskeyAssertion,
        PasskeyPublicKey, ProposalApproval, Signed, Timestamp, TrustedPasskey,
        trusted_key::{Base64Url, CredentialId, PasskeyAlgorithm, RelyingParty},
    },
    separation,
};
use ployzd_core::{
    machine::{LocalMachine, LocalMachineRecord, LocalMachineStore, RecordOwner},
    sealing_key::SealingKey,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::timeout};
use waypost::readers::{Grant, Protocol};

const ORIGIN: &str = "https://dashboard.example.test";
const CLIENT: Protocol = Protocol(separation::MANAGEMENT_PROOF);

fn founder(dir: &Path, passkey: &SecretKey) -> Result<(LocalMachine, SealingPublicKey)> {
    let mut store = LocalMachineStore::open(dir)?;
    store.enroll(EnrollRequest {
        role: EnrollAs::Founder {
            initial_policy: Default::default(),
            name: MachineName::parse("lab")?,
            cluster_network: "10.210.0.0/16".parse()?,
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse()?)],
            grant: None,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    })?;
    store.approve_passkey(TrustedPasskey {
        passkey: Passkey {
            credential_id: CredentialId::try_from(Base64Url::new(vec![1, 2, 3, 4]))?,
            public_key: PasskeyPublicKey::parse(
                PasskeyAlgorithm::Eddsa,
                passkey.public().as_bytes(),
            )?,
            account: PasskeyAccount::parse("owner@example.test")?,
            relying_party: RelyingParty::of(&url::Url::parse(ORIGIN)?)?,
        },
        approved_by: PasskeyApprover::Server,
    })?;
    let key = SealingKey::generate();
    SealingKey::set(dir, Some(&key))?;
    Ok((
        LocalMachine::new(RecordOwner::spawn(store)?),
        key.public_key(),
    ))
}

// A software authenticator answers exactly the Ployz device prompt in this isolated test.
fn approval(
    local: &LocalMachine,
    cluster: SealingPublicKey,
    device: DeviceKey,
    signer: &SecretKey,
) -> Result<KeyStepRequest> {
    let record = local.record();
    let machine = record.machine().context("missing founder")?;
    let now = Timestamp::now();
    let draft = KeyStep::passkey_device(
        cluster,
        device,
        vec![KeyMember {
            id: machine.id,
            public_key: machine.public_key,
        }],
        OperationId::parse("0f8fad5bd9cb469fa16570867728950e")?,
        (now, Timestamp::from_millis(now.as_millis() + 600_000)?),
    )?;
    let proposal: Signed<ProposalApproval> =
        serde_json::from_value(json!({"body":draft.bundle, "signatures":[]}))?;
    let data = serde_json::to_vec(&json!({
        "type":"webauthn.get","challenge":URL_SAFE_NO_PAD.encode(proposal.challenge()),
        "origin":ORIGIN,"crossOrigin":false
    }))?;
    let mut authenticator_data = Sha256::digest(b"dashboard.example.test").to_vec();
    authenticator_data.extend([1, 0, 0, 0, 1]);
    let mut message = authenticator_data.clone();
    message.extend_from_slice(&Sha256::digest(&data));
    let assertion = PasskeyAssertion {
        credential_id: record.passkeys()[0].passkey.credential_id.clone(),
        authenticator_data: Base64Url::new(authenticator_data),
        client_data_json: Base64Url::new(data),
        signature: Base64Url::new(signer.sign(&message).to_bytes().to_vec()),
    };
    Ok(KeyStepRequest {
        step: serde_json::from_value(json!({
            "body":draft.step,"signatures":[],
            "proposal":{"body":draft.bundle,"signatures":[],"assertions":[assertion]}
        }))?,
    })
}

fn approved(record: &Arc<LocalMachineRecord>, id: EndpointId) -> Option<Grant<ManagementScope>> {
    let client = ClientKey::from_bytes(*id.as_bytes());
    record.management_scope(&client).map(Grant::Held)
}

async fn endpoint() -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")?
        .alpns(vec![b"lab/read/1".to_vec()])
        .bind()
        .await?)
}

async fn authenticate(
    capability: &ployz_core::ManagementCapability,
) -> Result<(
    waypost::readers::Visitor,
    iroh::endpoint::SendStream,
    iroh::endpoint::RecvStream,
    impl Sized,
)> {
    let server = endpoint().await?;
    let cli = endpoint().await?;
    let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    let (client, conn) = tokio::join!(cli.connect(addr, b"lab/read/1"), async {
        server
            .accept()
            .await
            .context("stopped")?
            .await
            .context("accept")
    });
    let (client, conn) = (client?, conn?);
    let (mut send, recv) = client.open_bi().await?;
    let ployz_proof = ployz_connect::transport::management_proof(&client, capability)?;
    let signing_key = SecretKey::from_bytes(capability.client_secret());
    let label = b"ployz management client proof v1";
    let mut exported = [0; 32];
    conn.export_keying_material(&mut exported, label, &[])
        .unwrap();
    let signature = signing_key.sign(&[label.as_slice(), &exported].concat());
    assert_eq!(&ployz_proof[..32], signing_key.public().as_bytes());
    assert_eq!(&ployz_proof[32..], &signature.to_bytes());
    send.write_all(&ployz_proof).await?;
    let (visitor, out, input) = CLIENT
        .accept(&conn, Duration::from_secs(3))
        .await
        .context("no proof")?;
    Ok((visitor, out, recv, (server, cli, client, conn, send, input)))
}

#[tokio::test]
async fn negotiation_never_grants_reads_and_cloud_never_becomes_a_device() -> Result<()> {
    use ployz_core::{ManagementClientLabel, SetManagementClientRequest};
    timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let (local, _) = founder(dir.path(), &SecretKey::generate())?;
        let label = ManagementClientLabel::cloud();
        let pending = local
            .set_management_client(SetManagementClientRequest::Set {
                label: label.clone(),
            })
            .await?
            .capability
            .context("missing pending candidate")?;
        let policy = local.owner().watch();
        let (visitor, _out, _recv, _link) = authenticate(&pending).await?;
        assert!(
            visitor
                .read(policy.clone(), approved, async |_| ())
                .await
                .is_none()
        );
        let client = ClientKey::from_bytes(*visitor.id().as_bytes());
        local.activate_management_client(client).await?;
        assert_eq!(
            visitor
                .read(policy.clone(), approved, async |scope| *scope)
                .await,
            Some(ManagementScope::Operator)
        );
        local
            .set_management_client(SetManagementClientRequest::Clear { label })
            .await?;
        assert!(visitor.read(policy, approved, async |_| ()).await.is_none());
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn passkey_approval_and_removal_govern_a_live_waypost_reader() -> Result<()> {
    timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let owner = SecretKey::generate();
        let laptop = SecretKey::generate();
        let key = DeviceKey::from_bytes(*laptop.public().as_bytes());
        let (local, cluster) = founder(dir.path(), &owner)?;
        let policy = local.owner().watch();

        let capability = ployz_core::ManagementCapability::new(
            local.record().management_secret().public_key(),
            laptop.to_bytes(),
        );
        let (visitor, mut out, mut recv, _link) = authenticate(&capability).await?;
        assert!(
            visitor
                .read(policy.clone(), approved, async |_| ())
                .await
                .is_none()
        );
        let request = approval(&local, cluster, key, &owner)?;
        local.key_step(request.clone()).await?;
        assert_eq!(
            visitor
                .read(policy.clone(), approved, async |scope| *scope)
                .await,
            Some(ManagementScope::Full)
        );

        let (opened, opening) = oneshot::channel();
        let watching = visitor.read(policy.clone(), approved, async move |_| {
            out.write_all(b"approved").await.unwrap();
            let _ = opened.send(());
            std::future::pending::<()>().await
        });
        let (read, removal) = tokio::join!(watching, async {
            opening.await.unwrap();
            let mut answer = [0; 8];
            recv.read_exact(&mut answer).await.unwrap();
            assert_eq!(answer, *b"approved");
            local
                .set_device(SetDeviceRequest::Remove { code: key.code() })
                .await
        });
        removal?;
        assert!(read.is_none());
        assert!(local.key_step(request).await.is_err());
        assert!(visitor.read(policy, approved, async |_| ()).await.is_none());
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
