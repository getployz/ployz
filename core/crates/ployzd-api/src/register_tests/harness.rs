use ployz_core::{
    AdvertisedEndpoint, Machine, MachineId, MachineName, MachineRpc, MachineRuntime,
    RegisterRequest, Registered, RpcError, RpcResponseBody, WireGuardPublicKey, op,
};
use tonic::Request;

use crate::machine_api::MachineService;
use ployzd_core::machine::{LocalMachine, LocalMachineError, LocalMachineStore, RecordOwner};
use ployzd_core::owners::{MachineView, ViewedMachines};

pub(super) fn participating() -> (LocalMachine, Machine, std::path::PathBuf) {
    let (dir, owner, founder) = open_store("ployzd-register");
    (LocalMachine::new(owner), founder, dir)
}

pub(super) fn open_store(prefix: &str) -> (std::path::PathBuf, RecordOwner, Machine) {
    let data_dir = std::env::temp_dir().join(format!("{prefix}-{}", MachineId::random()));
    let store = ployzd_core::machine::test_support::founder(&data_dir, "edge");
    let founder = store.record().machine().unwrap().clone();
    (data_dir, RecordOwner::spawn(store).unwrap(), founder)
}

pub(super) fn machine_service(owner: RecordOwner) -> MachineService {
    let view = MachineView::fixed(ViewedMachines::from_assignments(&owner.record()));
    MachineService::new(owner).with_machines(view)
}

pub(super) fn with_profiles(entry: LocalMachine, profiles: Vec<Machine>) -> LocalMachine {
    entry.with_machine_view(Some(MachineView::fixed(ViewedMachines::new(
        profiles,
        Vec::new(),
    ))))
}

pub(super) async fn allocation(entry: &LocalMachine) -> Vec<Machine> {
    entry
        .list_machines(
            None,
            ployz_core::ListMachinesRequest::projected(ployz_core::ListedProjection::Allocation),
        )
        .await
        .unwrap()
        .enrollment
        .unwrap()
        .machines
}

pub(super) fn waypost_key() -> ployz_core::WaypostPublicKey {
    use rand_core::TryRngCore;
    let mut seed = [0; 32];
    rand_core::OsRng.try_fill_bytes(&mut seed).unwrap();
    ployz_core::WaypostPublicKey(
        ed25519_dalek::SigningKey::from_bytes(&seed)
            .verifying_key()
            .to_bytes(),
    )
}

pub(super) fn request(name: &str, public_key: WireGuardPublicKey) -> RegisterRequest {
    RegisterRequest {
        join_approval: None,
        join_confirmation: None,
        machine_id: MachineId::random(),
        assigned_subnet: Some("10.210.1.0/24".parse().unwrap()),
        initial_policy: Default::default(),
        name: MachineName::parse(name).unwrap(),
        storage: ployz_core::StorageChoice::None,
        public_key,
        waypost_key: waypost_key(),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.9:51820".parse().unwrap())],
        runtime: MachineRuntime::default(),
        capabilities: vec![
            ployz_core::JOIN_TRUST_CAPABILITY.to_owned(),
            ployz_core::SET_CLUSTER_DOORS_CAPABILITY.to_owned(),
        ],
        first_key: None,
        adding_cli_approves: false,
    }
}

pub(super) async fn rpc_register(
    service: &MachineService,
    body: RegisterRequest,
) -> Result<Registered, RpcError> {
    let request = Request::new(op::Register::into_request(body).encode().unwrap());
    let response = service
        .register(request)
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    if let RpcResponseBody::Error(error) = &response.body {
        return Err(error.clone());
    }
    Ok(response.decode::<op::Register>().unwrap())
}

/// The Device an entry trusts to sign the joins it proposes.
pub(super) fn join_signer() -> ployz_core::authority::Signer {
    ployz_core::authority::Signer::from_seed(&[1; 32])
}

/// Approve `signer` at `entry`'s console, unless it already trusts it.
pub(super) async fn trust_device(entry: &LocalMachine, signer: &ployz_core::authority::Signer) {
    let key = signer.public().into();
    if entry.record().devices().any(|device| device == key) {
        return;
    }
    entry
        .clone()
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Approve { key })
        .await
        .unwrap();
}

/// Forget `app/api` at `entry` as of now, signed by [`join_signer`], which `entry` then
/// trusts, so `entry` keeps a floor for it.
pub(super) async fn forget_api(entry: &LocalMachine) -> ployz_core::QualifiedService {
    use ployz_core::authority::{PayloadDigest, ServiceVersion, Signed, SignerKey, Timestamp};
    let signer = join_signer();
    trust_device(entry, &signer).await;
    let body = ServiceVersion {
        forget_older: true,
        cluster: ployzd_core::sealing_key::SealingKey::load(entry.owner().data_dir())
            .unwrap()
            .expect("the entry holds the Sealing Key")
            .public_key(),
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        service: ployz_core::ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::from_bytes([1; 32]),
        signed_at: Timestamp::now(),
        signer: SignerKey::Device(signer.public().into()),
        proposal: None,
        parent: None,
        from: None,
    };
    let forgot = entry
        .forget_versions(ployz_core::ForgetVersionsRequest {
            versions: vec![Signed::sign(&body, &signer).unwrap()],
        })
        .await
        .unwrap();
    assert!(
        matches!(
            forgot.outcomes[..],
            [ployz_core::ForgetOutcome::Raised { .. }]
        ),
        "{forgot:?}"
    );
    ployz_core::QualifiedService::parse("app/api").unwrap()
}

/// Register `request` at `entry` as a person's driver does: ask, sign the join the entry
/// proposes with [`join_signer`], which the entry then trusts, and ask again under that
/// approval. A request the entry already answered is answered from what it kept.
pub(super) async fn register_approved(
    entry: &LocalMachine,
    request: &RegisterRequest,
) -> Result<Registered, LocalMachineError> {
    use ployz_core::authority::{AuthorityRefusal, Signed};
    let signer = join_signer();
    trust_device(entry, &signer).await;
    match entry.register(request.clone()).await {
        Err(LocalMachineError::JoinRefused(AuthorityRefusal::Unsigned { .. })) => {}
        answered => return answered,
    }
    let mut body = entry
        .pending_joins(None)
        .await?
        .joins
        .into_iter()
        .find(|join| join.machine.id == request.machine_id)
        .expect("the entry proposed this join");
    body.signer = signer.public().into();
    body.devices = entry.record().devices().collect();
    entry
        .register(RegisterRequest {
            join_approval: Some(Signed::sign(&body, &signer).unwrap()),
            ..request.clone()
        })
        .await
}

/// [`register_approved`], then the joiner's confirmation that it opened its capsule, made
/// from the entry's own Sealing Key, so the entry publishes the assignment.
pub(super) async fn register_published(
    entry: &LocalMachine,
    request: &RegisterRequest,
) -> Result<Registered, LocalMachineError> {
    let registered = register_approved(entry, request).await?;
    let approval = registered
        .assigned_machine
        .join_approval
        .clone()
        .expect("an approved registration carries its approval");
    let key = ployzd_core::sealing_key::SealingKey::load(entry.owner().data_dir())
        .unwrap()
        .expect("the entry holds the Sealing Key");
    entry
        .register(RegisterRequest {
            join_confirmation: Some(key.confirm_join(&approval)),
            join_approval: Some(approval),
            ..request.clone()
        })
        .await
}

pub(super) fn signed_bootstrap(
    joiner: &LocalMachineStore,
) -> Vec<ployz_core::authority::join::JoinAllocation> {
    joiner
        .record()
        .machine()
        .unwrap()
        .join_approval
        .as_ref()
        .unwrap()
        .open()
        .unwrap()
        .bootstrap
}
