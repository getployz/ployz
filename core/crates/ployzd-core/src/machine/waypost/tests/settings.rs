use std::collections::BTreeSet;

use super::*;
use crate::machine::{
    CertificateFingerprint, Declared, LocalMachineRecord, SettingConflict,
    waypost::setting::{CertificatePolicy, Setting, Value},
};
use ployz_core::{
    CertificateHost, ClusterName, IngressDoors, MachineUpdate, PlatformPurpose,
    RegistryLoginChange, SealedLogin, SetRegistryLoginRequest,
    authority::{BucketApproval, BucketPlace, BucketRecord, Member, SignerKey, Timestamp},
};

struct Three {
    _dir: tempfile::TempDir,
    a: Embedded,
    b: Embedded,
    c: Embedded,
}

impl Three {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = attached(entry(&root.join("a"))).await;
        let b = attached(enroll(&a.local, &root.join("b"), 1).await).await;
        assert!(pull(&b, &a, None).await.unwrap());
        let c = attached(enroll(&a.local, &root.join("c"), 2).await).await;
        assert!(pull(&c, &a, None).await.unwrap());
        assert!(pull(&b, &a, None).await.unwrap());
        Self { _dir: dir, a, b, c }
    }
}

fn changes(local: &LocalMachine) -> Vec<Fact> {
    local
        .record()
        .history
        .facts
        .iter()
        .filter(|f| matches!(f, Fact::Setting(_)))
        .cloned()
        .collect()
}

fn latest(local: &LocalMachine) -> Setting {
    match changes(local).pop().unwrap() {
        Fact::Setting(s) => *s,
        Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) => unreachable!(),
    }
}

async fn deliver(to: &LocalMachine, from: &LocalMachine, facts: Vec<Fact>) {
    to.receive_facts(
        owner(&from.record()).unwrap(),
        to.record().history.revision(),
        None,
        facts.into_iter().map(|f| (f, None)).collect(),
        true,
    )
    .await
    .unwrap();
}

/// Withdraw `target` at `at` with no witness, as a Server before witnesses did.
async fn withdraw_unwitnessed(at: &LocalMachine, target: &LocalMachine) {
    let target = RemovedMember {
        id: target.record().id(),
        public_key: Some(target.record().private_key().public_key()),
    };
    at.owner()
        .mutate(move |store| {
            let withdrawal = Withdrawal::issue(store.record(), target).unwrap();
            store.commit_facts(vec![Fact::Deny(withdrawal)])
        })
        .await
        .unwrap()
        .unwrap();
}

fn denies(local: &LocalMachine) -> Vec<Fact> {
    local
        .record()
        .history
        .facts
        .iter()
        .filter(|f| matches!(f, Fact::Deny(_)))
        .cloned()
        .collect()
}

fn id(fact: &Fact) -> [u8; 32] {
    fact.digest().unwrap()
}

fn name(text: &str) -> ClusterName {
    ClusterName::parse(text).unwrap()
}

fn host() -> CertificateHost {
    CertificateHost::parse("shop.example.com").unwrap()
}

fn policy(local: &LocalMachine) -> CertificatePolicy {
    local.record().certificate_policy(&host()).unwrap()
}

#[tokio::test]
async fn settings_converge_in_any_delivery_order_and_a_delayed_clear_wins() {
    let Three { a, b, c, _dir } = Three::new().await;
    assert_eq!(a.local.record().cluster_doors(), Ok(Declared::Missing));
    assert_eq!(a.local.record().cluster_name(), None);
    let doors = IngressDoors::public();
    assert!(
        a.local
            .set_cluster_doors(Some(doors.clone()))
            .await
            .unwrap()
    );
    assert!(
        !a.local
            .set_cluster_doors(Some(doors.clone()))
            .await
            .unwrap()
    );
    assert!(a.local.set_cluster_doors(None).await.unwrap());
    assert_eq!(a.local.record().cluster_doors(), Ok(Declared::Cleared));

    let [open, clear] = <[Fact; 2]>::try_from(changes(&a.local)).unwrap();
    // The clear names an open B has not seen. It waits, it is not dropped.
    deliver(&b.local, &a.local, vec![clear.clone()]).await;
    assert_eq!(b.local.record().cluster_doors(), Ok(Declared::Missing));
    deliver(&b.local, &a.local, vec![clear, open.clone()]).await;
    assert_eq!(b.local.record().cluster_doors(), Ok(Declared::Cleared));
    let held = b.local.record().history.digest();
    deliver(&b.local, &a.local, vec![open]).await;
    assert_eq!(b.local.record().history.digest(), held);
    assert_eq!(b.local.record().cluster_doors(), Ok(Declared::Cleared));

    assert!(a.local.set_cluster_name(name("alpha")).await.unwrap());
    let fingerprint = CertificateFingerprint([1; 32]);
    a.local
        .set_certificate_policy(host(), Some(fingerprint))
        .await
        .unwrap();
    let set = policy(&a.local);
    assert_eq!((set.state, set.revision), (Declared::Set(fingerprint), 1));
    a.local.set_certificate_policy(host(), None).await.unwrap();
    let cleared = policy(&a.local);
    assert_eq!((&cleared.state, cleared.revision), (&Declared::Cleared, 2));
    assert_ne!(cleared.binding, set.binding);

    assert!(pull(&c, &a, None).await.unwrap());
    assert_eq!(c.local.record().cluster_name(), Some(name("alpha")));
    assert_eq!(c.local.record().cluster_doors(), Ok(Declared::Cleared));
    assert_eq!(policy(&c.local), cleared);
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn concurrent_changes_fail_closed_until_one_explicit_write_settles_them() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    a.local.set_cluster_doors(None).await.unwrap();
    b.local
        .set_cluster_doors(Some(IngressDoors::closed()))
        .await
        .unwrap();
    a.local.set_cluster_name(name("alpha")).await.unwrap();
    b.local.set_cluster_name(name("beta")).await.unwrap();
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&b, &a, None).await.unwrap());
    for site in [&a, &b] {
        assert_eq!(
            site.local.record().cluster_doors(),
            Err(SettingConflict("Doors"))
        );
    }
    // Name never blocks. Both pick the same winner by author ID.
    let winner = [&a, &b]
        .into_iter()
        .max_by_key(|site| site.local.record().id())
        .unwrap();
    let expected = if winner.local.record().id() == a.local.record().id() {
        name("alpha")
    } else {
        name("beta")
    };
    for site in [&a, &b] {
        assert_eq!(site.local.record().cluster_name(), Some(expected.clone()));
    }
    b.local.set_cluster_doors(None).await.unwrap();
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&c, &a, None).await.unwrap());
    for site in [&a, &b, &c] {
        assert_eq!(site.local.record().cluster_doors(), Ok(Declared::Cleared));
    }
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn an_altered_binding_or_a_claim_for_another_server_is_refused() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local.set_cluster_name(name("alpha")).await.unwrap();
    let signed = latest(&a.local);
    let mut altered = Vec::new();
    for edit in [
        (|s: &mut Setting, _: &Member| s.generation = 2) as fn(&mut Setting, &Member),
        |s, _| s.value = Value::Name(name("beta")),
        |s, other| s.author = other.clone(),
        |s, _| {
            s.after.insert([9; 32]);
        },
    ] {
        let mut setting = signed.clone();
        edit(&mut setting, &owner(&b.local.record()).unwrap());
        altered.push(Fact::Setting(Box::new(setting)));
    }
    // Correctly signed, but A cannot speak for B's ingress role.
    let claim = Setting::issue(
        &a.local.record(),
        1,
        BTreeSet::new(),
        Value::Ingress {
            member: owner(&b.local.record()).unwrap(),
            accepts: true,
        },
    )
    .unwrap();
    altered.push(Fact::Setting(Box::new(claim)));
    // Correctly signed, but a skipped revision would win the Name forever.
    let ahead = Setting::issue(
        &a.local.record(),
        7,
        BTreeSet::new(),
        Value::Name(name("zeta")),
    )
    .unwrap();
    altered.push(Fact::Setting(Box::new(ahead)));
    let before = c.local.record().history.digest();
    deliver(&c.local, &a.local, altered).await;
    assert_eq!(c.local.record().history.digest(), before);
    assert_eq!(c.local.record().cluster_name(), None);
    deliver(&c.local, &a.local, changes(&a.local)).await;
    assert_eq!(c.local.record().cluster_name(), Some(name("alpha")));
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_removed_author_can_still_narrow_but_never_widen() {
    let Three { a, b, c, _dir } = Three::new().await;
    let fingerprint = CertificateFingerprint([4; 32]);
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    a.local
        .set_certificate_policy(host(), Some(fingerprint))
        .await
        .unwrap();
    assert!(pull(&c, &a, None).await.unwrap());
    a.local.set_certificate_policy(host(), None).await.unwrap();
    a.local
        .set_cluster_doors(Some(IngressDoors::both()))
        .await
        .unwrap();
    a.local.set_cluster_name(name("late")).await.unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    withdraw_unwitnessed(&b.local, &a.local).await;
    // C learns the removal and A's late changes in one batch from B. No
    // active Member witnessed them, so the widening and the name stay out.
    assert!(pull(&c, &b, None).await.unwrap());
    let record = c.local.record();
    assert!(record.removes_member(a.local.record().id(), None));
    assert_eq!(policy(&c.local).state, Declared::Cleared);
    assert_eq!(
        record.cluster_doors(),
        Ok(Declared::Set(IngressDoors::public()))
    );
    assert_eq!(record.cluster_name(), None);
    // Held settings survive the author's removal and a restart.
    let path = c.local.owner().data_dir().to_owned();
    c.router.shutdown().await.unwrap();
    c.local.owner().close().await.unwrap();
    drop(c);
    let c = local(LocalMachineStore::open(path).unwrap());
    assert_eq!(policy(&c).state, Declared::Cleared);
    assert_eq!(
        c.record().cluster_doors(),
        Ok(Declared::Set(IngressDoors::public()))
    );
    for site in [a, b] {
        site.router.shutdown().await.unwrap();
    }
}

fn bucket(local: &LocalMachine, generation: u64, name: &str) -> BucketApproval {
    let cluster = local.record().membership_cluster.unwrap();
    let signer = ApprovingCluster::new(1).signer;
    let record = BucketRecord {
        cluster,
        generation,
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: name.into(),
        region: "auto".into(),
        credentials: ployz_core::seal_platform(
            &cluster,
            PlatformPurpose::BackupBucket,
            br#"{"access_key_id":"id","secret_access_key":"plain-secret"}"#,
        )
        .unwrap(),
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(signer.public().into()),
    };
    BucketApproval::Signed(Signed::sign(&record, &signer).unwrap())
}

fn place(approval: &BucketApproval) -> BucketPlace {
    ployz_core::authority::bucket::place(approval).unwrap()
}

#[tokio::test]
async fn a_bucket_keeps_the_customer_approval_and_refuses_a_rollback() {
    let Three { a, b, c, _dir } = Three::new().await;
    let first = bucket(&a.local, 1, "backups");
    a.local.publish_bucket(first.clone()).await.unwrap();
    a.local.publish_bucket(first.clone()).await.unwrap();
    assert_eq!(
        a.local.record().bucket_approval(&place(&first), None),
        Ok(Some(first.clone()))
    );
    assert!(matches!(
        a.local.publish_bucket(bucket(&a.local, 1, "backups")).await,
        Err(crate::machine::LocalMachineError::Backup(_))
    ));
    let second = bucket(&a.local, 2, "backups");
    a.local.publish_bucket(second.clone()).await.unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    assert_eq!(
        b.local.record().bucket_approval(&place(&first), None),
        Ok(Some(second.clone()))
    );
    // A Server cannot replay an older customer approval over a newer one.
    let held = b.local.record();
    let head = *held
        .history
        .index
        .keys()
        .find(|id| matches!(held.history.get(id), Some(Fact::Setting(s)) if s.generation == 2))
        .unwrap();
    let rollback = Setting::issue(
        &a.local.record(),
        3,
        BTreeSet::from([head]),
        Value::Bucket(Box::new(first.clone())),
    )
    .unwrap();
    deliver(&b.local, &a.local, vec![Fact::Setting(Box::new(rollback))]).await;
    assert_eq!(
        b.local.record().bucket_approval(&place(&first), None),
        Ok(Some(second))
    );
    let stored = fs::read(b.local.owner().data_dir().join(FILE)).unwrap();
    assert!(!stored.windows(12).any(|w| w == b"plain-secret"));
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_ingress_role_is_each_servers_own_signed_setting_not_its_profile() {
    let Three { a, b, c, _dir } = Three::new().await;
    let b_id = b.local.record().id();
    let update = |local: &LocalMachine, update: MachineUpdate| {
        let owner = local.owner().clone();
        async move {
            owner
                .mutate(move |store| store.update(update, &[]).map(drop))
                .await
                .unwrap()
        }
    };
    let role = |accepts| MachineUpdate {
        accepts_ingress: Some(accepts),
        ..Default::default()
    };
    // B serves only while it may hold keys, so a refused profile write in the
    // same update cannot leave one without the other.
    let serves = |local: &LocalMachine| {
        let record = local.record();
        let serves = record.machine().unwrap().accepts_ingress;
        assert_eq!(serves, record.certificate_holders().contains(&b_id));
        serves
    };
    // Another Server lists B by B's signed role, whatever B's profile claims.
    let listed = |local: &LocalMachine, claimed| {
        let record = local.record();
        let mut row = record
            .assignments()
            .iter()
            .find(|row| row.id == b_id)
            .cloned()
            .unwrap();
        row.accepts_ingress = claimed;
        let view = crate::owners::ViewedMachines::new(vec![row], Vec::new());
        let listed = crate::owners::ViewedMachines::reproject(&record, Some(&view));
        let listed = listed.get(&b_id).unwrap().accepts_ingress;
        assert_eq!(listed, record.certificate_holders().contains(&b_id));
        listed
    };
    assert!(serves(&b.local) && listed(&a.local, false));
    let refused = MachineUpdate {
        advertised_endpoints: Some(Vec::new()),
        ..role(false)
    };
    assert!(update(&b.local, refused).await.is_err());
    assert!(!serves(&b.local));
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(!listed(&a.local, true));
    update(&b.local, role(true)).await.unwrap();
    let revision = b.local.record().history.revision();
    update(&b.local, role(true)).await.unwrap();
    assert_eq!(b.local.record().history.revision(), revision);
    assert!(serves(&b.local));
    assert!(!listed(&a.local, true));
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(listed(&a.local, false));
    // A restart reads the role back from the signed history.
    let path = b.local.owner().data_dir().to_owned();
    b.router.shutdown().await.unwrap();
    b.local.owner().close().await.unwrap();
    drop(b);
    let b = local(LocalMachineStore::open(path).unwrap());
    assert!(serves(&b));
    for site in [a, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_witnessed_removal_carries_settings_to_lagging_and_new_servers() {
    let Three { a, b, c, _dir } = Three::new().await;
    let first = bucket(&a.local, 1, "backups");
    a.local.publish_bucket(first.clone()).await.unwrap();
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    assert!(pull(&c, &a, None).await.unwrap());
    a.local
        .set_cluster_doors(Some(IngressDoors::both()))
        .await
        .unwrap();
    a.local.set_cluster_name(name("late")).await.unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    let a_id = a.local.record().id();
    forget(&b.local, a_id).await;
    // C held only A's first Doors. B's witness brings the rest.
    assert!(pull(&c, &b, None).await.unwrap());
    let d = attached(enroll(&b.local, &_dir.path().join("d"), 4).await).await;
    assert!(pull(&d, &b, None).await.unwrap());
    for site in [&b, &c, &d] {
        let record = site.local.record();
        assert!(record.removes_member(a_id, None));
        assert_eq!(
            record.cluster_doors(),
            Ok(Declared::Set(IngressDoors::both()))
        );
        assert_eq!(record.cluster_name(), Some(name("late")));
        assert_eq!(
            record.bucket_approval(&place(&first), None),
            Ok(Some(first.clone()))
        );
    }
    // A change signed after the withdrawal is refused, and so is A's own witness.
    let held = d.local.record();
    let both = changes(&d.local)
        .into_iter()
        .find(|f| matches!(f, Fact::Setting(s) if s.value == Value::Doors(Some(IngressDoors::both()))))
        .unwrap();
    let forged = Setting::issue(
        &a.local.record(),
        3,
        BTreeSet::from([id(&both)]),
        Value::Doors(Some(IngressDoors::public())),
    )
    .unwrap();
    let late = Setting::issue(
        &a.local.record(),
        1,
        BTreeSet::new(),
        Value::Witness {
            withdrawal: id(&denies(&b.local).pop().unwrap()),
            part: 1,
            settings: BTreeSet::from([id(&both)]),
        },
    )
    .unwrap();
    let mut replay = changes(&b.local);
    replay.extend([
        Fact::Setting(Box::new(forged)),
        Fact::Setting(Box::new(late)),
    ]);
    deliver(&d.local, &b.local, replay).await;
    assert_eq!(d.local.record().history.digest(), held.history.digest());
    // B's next write names A's change, so it reaches every Server.
    assert!(
        b.local
            .set_cluster_doors(Some(IngressDoors::closed()))
            .await
            .unwrap()
    );
    assert!(pull(&c, &b, None).await.unwrap());
    assert!(pull(&d, &b, None).await.unwrap());
    for site in [&c, &d] {
        assert_eq!(
            site.local.record().cluster_doors(),
            Ok(Declared::Set(IngressDoors::closed()))
        );
    }
    for site in [a, b, c, d] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_departed_authors_change_without_a_counted_successor_never_becomes_current() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    a.local
        .set_cluster_doors(Some(IngressDoors::both()))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    let [public, both] = <[Fact; 2]>::try_from(changes(&a.local)).unwrap();
    forget(&b.local, a.local.record().id()).await;
    deliver(&c.local, &b.local, denies(&b.local)).await;
    // A successor that is itself refused cannot leave its predecessor behind.
    let refused = Setting::issue(
        &b.local.record(),
        5,
        BTreeSet::from([id(&public)]),
        Value::Doors(Some(IngressDoors::closed())),
    )
    .unwrap();
    let before = c.local.record().history.digest();
    deliver(
        &c.local,
        &b.local,
        vec![public.clone(), Fact::Setting(Box::new(refused))],
    )
    .await;
    // Nor does the witnessed successor's absence, or the witness's absence.
    deliver(&c.local, &b.local, vec![public.clone()]).await;
    deliver(&c.local, &b.local, vec![public, both]).await;
    assert_eq!(c.local.record().history.digest(), before);
    assert_eq!(c.local.record().cluster_doors(), Ok(Declared::Missing));
    assert!(pull(&c, &b, None).await.unwrap());
    assert_eq!(
        c.local.record().cluster_doors(),
        Ok(Declared::Set(IngressDoors::both()))
    );
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_delayed_clear_beats_a_witness_that_changes_no_revision() {
    let Three { a, b, c, _dir } = Three::new().await;
    let fingerprint = CertificateFingerprint([6; 32]);
    a.local
        .set_certificate_policy(host(), Some(fingerprint))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    a.local.set_certificate_policy(host(), None).await.unwrap();
    let clear = changes(&a.local).pop().unwrap();
    forget(&b.local, a.local.record().id()).await;
    assert!(pull(&c, &b, None).await.unwrap());
    let carried = policy(&c.local);
    assert_eq!(policy(&b.local), carried);
    assert_eq!(
        (&carried.state, carried.revision),
        (&Declared::Set(fingerprint), 1)
    );
    deliver(&c.local, &b.local, vec![clear]).await;
    let cleared = policy(&c.local);
    assert_eq!((&cleared.state, cleared.revision), (&Declared::Cleared, 2));
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_second_removal_restates_what_the_first_witnessed() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    forget(&b.local, a.local.record().id()).await;
    assert!(pull(&c, &b, None).await.unwrap());
    forget(&c.local, b.local.record().id()).await;
    let d = attached(enroll(&c.local, &_dir.path().join("d"), 4).await).await;
    assert!(pull(&d, &c, None).await.unwrap());
    for site in [&c, &d] {
        assert_eq!(
            site.local.record().cluster_doors(),
            Ok(Declared::Set(IngressDoors::public()))
        );
    }
    for site in [a, b, c, d] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_witness_whose_signer_leaves_unrestated_fails_closed_until_set_again() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    forget(&b.local, a.local.record().id()).await;
    assert!(pull(&c, &b, None).await.unwrap());
    assert_eq!(
        c.local.record().cluster_doors(),
        Ok(Declared::Set(IngressDoors::public()))
    );
    withdraw_unwitnessed(&c.local, &b.local).await;
    assert_eq!(
        c.local.record().cluster_doors(),
        Err(SettingConflict("Doors"))
    );
    assert!(
        c.local
            .set_cluster_doors(Some(IngressDoors::public()))
            .await
            .unwrap()
    );
    assert_eq!(
        c.local.record().cluster_doors(),
        Ok(Declared::Set(IngressDoors::public()))
    );
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn only_an_exact_departed_member_clear_counts_without_the_roster() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local
        .set_cluster_doors(Some(IngressDoors::public()))
        .await
        .unwrap();
    a.local
        .set_certificate_policy(host(), Some(CertificateFingerprint([7; 32])))
        .await
        .unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    assert!(pull(&c, &a, None).await.unwrap());
    // D joins through A. C never sees that Join, so to C D is no Member.
    let d = attached(enroll(&a.local, &_dir.path().join("d"), 4).await).await;
    assert!(pull(&d, &a, None).await.unwrap());
    d.local
        .set_cluster_doors(Some(IngressDoors::closed()))
        .await
        .unwrap();
    d.local.set_cluster_doors(None).await.unwrap();
    let outsider: Vec<Fact> = changes(&d.local)
        .into_iter()
        .filter(|f| matches!(f, Fact::Setting(s) if s.author == owner(&d.local.record()).unwrap()))
        .collect();
    assert_eq!(outsider.len(), 2);
    // A relays them. D's clear is no former Member's clear, and it vouches
    // for no positive change of its own.
    let before = c.local.record().history.digest();
    deliver(&c.local, &a.local, outsider).await;
    assert_eq!(c.local.record().history.digest(), before);
    assert_eq!(
        c.local.record().cluster_doors(),
        Ok(Declared::Set(IngressDoors::public()))
    );
    // A former Member's delayed clear still lands, with the change it replaces.
    let fingerprint = CertificateFingerprint([8; 32]);
    a.local
        .set_certificate_policy(host(), Some(fingerprint))
        .await
        .unwrap();
    a.local.set_certificate_policy(host(), None).await.unwrap();
    let late: Vec<Fact> = changes(&a.local).into_iter().rev().take(2).collect();
    withdraw_unwitnessed(&b.local, &a.local).await;
    deliver(&c.local, &b.local, denies(&b.local)).await;
    deliver(&c.local, &b.local, late).await;
    let cleared = policy(&c.local);
    assert_eq!((&cleared.state, cleared.revision), (&Declared::Cleared, 3));
    for site in [a, b, c, d] {
        site.router.shutdown().await.unwrap();
    }
}

/// The rule `id` at `generation`, signed by the Cluster's approving Device for `local`.
fn held_rule(
    local: &LocalMachine,
    id: u8,
    generation: u64,
    earlier_ms: u64,
) -> crate::machine::waypost::setting::HeldRule {
    use ployz_core::authority::{
        AutoDeployRule, BuildPolicy, CommitSha, RuleId, RuleService,
        rule::{Builder, GithubSource, PolicyCache, PolicyMethod, RuleEvent, RuleSource, template},
    };
    let record = local.record();
    let signer = ApprovingCluster::new(1).signer;
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let web = ployz_core::ServiceName::parse("web").unwrap();
    let spec: ployz_core::RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "web",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "x", "pull_policy": "missing"}
    }))
    .unwrap();
    let builder = "1234567890abcdef1234567890abcdef12345678";
    let rule = AutoDeployRule {
        proposal: None,
        preview: None,
        cluster: record.membership_cluster.unwrap(),
        rule: RuleId::from_bytes([id; 16]),
        generation,
        namespace: namespace.clone(),
        machines: vec![record.id()],
        source: RuleSource::Github(GithubSource {
            repository_id: 4243,
            owner_id: 5001,
            repository: "acme/web".to_owned(),
            branch: "main".to_owned(),
            workflow: ".github/workflows/ployz-build.yml".to_owned(),
            events: vec![RuleEvent::Push],
            builder: Builder {
                r#ref: format!("getployz/build/.github/workflows/build.yml@{builder}"),
                sha: CommitSha::parse(builder).unwrap(),
            },
            legacy_runner: None,
        }),
        services: vec![RuleService {
            name: web.clone(),
            template: template(&spec, &namespace).unwrap(),
            policy: Some(BuildPolicy {
                method: PolicyMethod::Dockerfile {
                    path: "Dockerfile".to_owned(),
                },
                context: ".".to_owned(),
                target: None,
                args: Default::default(),
                secrets: Default::default(),
                platforms: ["linux/amd64".to_owned()].into(),
                cache: PolicyCache::Off,
            }),
            secrets: None,
            seeded: None,
            image_from: None,
        }],
        issued_at: Timestamp::from_millis(Timestamp::now().as_millis() - earlier_ms).unwrap(),
        ended: false,
        signer: SignerKey::Device(signer.public().into()),
    };
    crate::machine::waypost::setting::HeldRule::new(
        Signed::sign(&rule, &signer).unwrap(),
        [(web, spec)].into(),
    )
    .unwrap()
}

async fn hold(
    local: &LocalMachine,
    held: &crate::machine::waypost::setting::HeldRule,
) -> Result<bool, StoreError> {
    let held = held.clone();
    local
        .owner()
        .mutate(move |store| store.write_setting(Value::Rule(Box::new(held))))
        .await
        .unwrap()
}

#[tokio::test]
async fn servers_that_each_held_one_rule_agree_and_hold_it_again() {
    let Three { a, b, c, _dir } = Three::new().await;
    let rule = held_rule(&a.local, 0x31, 1, 0);
    // Two runners checked in on two Servers before either heard of the other.
    assert!(hold(&a.local, &rule).await.unwrap());
    assert!(hold(&b.local, &rule).await.unwrap());
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&b, &a, None).await.unwrap());
    for site in [&a, &b] {
        assert_eq!(site.local.record().rule_heads(rule.rule).len(), 2);
        assert_eq!(
            site.local.record().held_rule(rule.rule),
            Ok(Some(rule.clone()))
        );
    }
    // The next runner to bring it settles both heads into one.
    hold(&a.local, &rule).await.unwrap();
    assert!(pull(&b, &a, None).await.unwrap());
    for site in [&a, &b] {
        assert_eq!(site.local.record().rule_heads(rule.rule).len(), 1);
        assert_eq!(
            site.local.record().held_rule(rule.rule),
            Ok(Some(rule.clone()))
        );
    }

    // Split heads of two generations: the newer settles them, the older is refused, both
    // in the check a runner's check-in runs before it spends its token and in Waypost.
    let check_hold = |site: &LocalMachine, held| {
        crate::machine::local_machine::rule_runner::check_hold(&site.record(), held).map(drop)
    };
    let older = held_rule(&a.local, 0x32, 1, 0);
    let newer = held_rule(&a.local, 0x32, 2, 0);
    assert!(hold(&a.local, &older).await.unwrap());
    assert!(hold(&c.local, &newer).await.unwrap());
    assert!(pull(&a, &c, None).await.unwrap());
    assert_eq!(a.local.record().rule_heads(older.rule).len(), 2);
    let refused = check_hold(&a.local, &older);
    assert!(
        matches!(&refused, Err(error) if older_refusal(error, 2, 1)),
        "{refused:?}"
    );
    assert!(hold(&a.local, &older).await.is_err());
    check_hold(&a.local, &newer).unwrap();
    hold(&a.local, &newer).await.unwrap();
    assert_eq!(a.local.record().rule_heads(newer.rule), vec![newer.clone()]);

    // Each Server took another person's: both read the newer, with nothing signed again.
    let sooner = held_rule(&a.local, 0x35, 2, 0);
    let later = held_rule(&a.local, 0x35, 3, 0);
    assert!(hold(&a.local, &sooner).await.unwrap());
    assert!(hold(&c.local, &later).await.unwrap());
    assert!(pull(&a, &c, None).await.unwrap());
    assert!(pull(&c, &a, None).await.unwrap());
    for site in [&a, &c] {
        let record = site.local.record();
        assert_eq!(record.held_rule(later.rule), Ok(Some(later.clone())));
    }

    // Two different rules of one generation: the one signed last holds, until a newer one
    // settles them.
    let first = held_rule(&a.local, 0x33, 2, 0);
    let second = held_rule(&a.local, 0x33, 2, 60_000);
    assert!(hold(&a.local, &first).await.unwrap());
    assert!(hold(&c.local, &second).await.unwrap());
    assert!(pull(&a, &c, None).await.unwrap());
    for brought in [&first, &second] {
        let refused = check_hold(&a.local, brought);
        assert!(
            matches!(&refused, Err(error) if older_refusal(error, 2, 2)),
            "{refused:?}"
        );
        assert!(hold(&a.local, brought).await.is_err());
    }
    let record = a.local.record();
    assert_eq!(record.held_rule(first.rule), Ok(Some(first.clone())));
    check_hold(&a.local, &held_rule(&a.local, 0x33, 3, 0)).unwrap();
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

fn older_refusal(error: &crate::machine::LocalMachineError, held: u64, offered: u64) -> bool {
    matches!(
        error,
        crate::machine::LocalMachineError::RuleRunnerRefused(
            crate::machine::local_machine::rule_runner::RuleRunnerRefusal::Install(
                crate::machine::waypost::setting::RuleRefusal::Older { held: h, offered: o }
            )
        ) if *h == held && *o == offered
    )
}

#[tokio::test]
async fn no_rule_of_generation_zero_replaces_anything() {
    let Three { a, b, c, _dir } = Three::new().await;
    let zero = held_rule(&a.local, 0x34, 0, 0);
    assert!(!zero.supersedes(0, []));
    assert!(hold(&a.local, &zero).await.is_err());
    assert!(held_rule(&a.local, 0x34, 1, 0).supersedes(1, []));
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

/// Unsigned changes written straight into the history, as a Server that kept no part of the
/// room for signed ones would, until it holds `total` settings.
async fn fill(local: &LocalMachine, total: usize) {
    let held = changes(local).len();
    local
        .owner()
        .mutate(move |store| {
            let facts = (held..total)
                .map(|n| {
                    let value = Value::Certificate {
                        host: CertificateHost::parse(format!("n{n}.example.com")).unwrap(),
                        fingerprint: Some(CertificateFingerprint([1; 32])),
                    };
                    let item = Setting::issue(store.record(), 1, BTreeSet::new(), value).unwrap();
                    Fact::Setting(Box::new(item))
                })
                .collect();
            store.commit_facts(facts)
        })
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_signed_end_lands_on_every_server_when_the_settings_history_is_full() {
    use crate::machine::{LocalMachineError, waypost::setting::HeldRule};
    let Three { a, b, c, _dir } = Three::new().await;
    let live = held_rule(&a.local, 0x41, 1, 0);
    let mut body = live.body().unwrap();
    (body.generation, body.ended) = (2, true);
    let signed = Signed::sign(&body, &ApprovingCluster::new(1).signer).unwrap();
    let end = HeldRule::new(signed, live.templates.clone()).unwrap();
    assert!(hold(&a.local, &live).await.unwrap());

    fill(&a.local, 767).await;
    a.local.set_cluster_name(name("last")).await.unwrap();
    let refused = a.local.set_cluster_name(name("one-more")).await;
    assert!(
        matches!(
            refused,
            Err(LocalMachineError::Store(StoreError::SettingsFull))
        ),
        "{refused:?}"
    );
    assert!(
        hold(&a.local, &held_rule(&a.local, 0x42, 1, 0))
            .await
            .unwrap()
    );

    fill(&a.local, 1024).await;
    let refused = hold(&a.local, &held_rule(&a.local, 0x43, 1, 0)).await;
    assert!(
        matches!(refused, Err(StoreError::SettingsFull)),
        "{refused:?}"
    );
    assert!(pull(&b, &a, None).await.unwrap());
    // Two Servers each take the end before either hears of the other. C was down throughout.
    assert!(hold(&a.local, &end).await.unwrap());
    assert!(hold(&b.local, &end).await.unwrap());
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&b, &a, None).await.unwrap());
    assert!(pull(&c, &a, None).await.unwrap());
    for site in [&a, &b, &c] {
        let record = site.local.record();
        assert_eq!(record.held_rule(end.rule), Ok(Some(end.clone())));
        assert_eq!(record.history.digest(), a.local.record().history.digest());
        // Asking again finds it off already, and takes no room.
        assert!(!hold(&site.local, &end).await.unwrap());
        assert_eq!(
            site.local.record().history.digest(),
            record.history.digest()
        );
    }
    let gone = c.local.record().id();
    forget(&a.local, gone).await;
    let record = a.local.record();
    assert!(record.assignments().iter().all(|row| row.id != gone));
    assert_eq!(record.held_rule(end.rule), Ok(Some(end)));
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

/// A login for ghcr.io that nothing opens, told apart from another by `byte`.
fn ghcr(byte: u8) -> SealedLogin {
    SealedLogin {
        host: "ghcr.io".to_owned(),
        sealed: ployz_core::Ciphertext::from_bytes(vec![byte; 48]),
    }
}

async fn keep(local: &LocalMachine, change: RegistryLoginChange) -> bool {
    local
        .owner()
        .mutate(move |store| store.write_setting(Value::RegistryLogin(change)))
        .await
        .unwrap()
        .unwrap()
}

/// What every one of `sites` pulls ghcr.io's images with, once each holds what all wrote.
async fn agreed(sites: [&Embedded; 3]) -> Option<SealedLogin> {
    for _ in 0..2 {
        for to in sites {
            for from in sites {
                if !std::ptr::eq(to, from) {
                    pull(to, from, None).await.unwrap();
                }
            }
        }
    }
    let [first, ..] = sites;
    let held = |site: &Embedded| site.local.record().registry_login("ghcr.io").cloned();
    for site in sites {
        assert_eq!(held(site), held(first));
    }
    held(first)
}

#[tokio::test]
async fn servers_settle_on_one_registry_login_whatever_races() {
    let Three { a, b, c, _dir } = Three::new().await;
    let sites = [&a, &b, &c];
    // Two people save at once: one of the two wins everywhere, and pulls never stop.
    assert!(keep(&a.local, RegistryLoginChange::Save(ghcr(1))).await);
    assert!(keep(&b.local, RegistryLoginChange::Save(ghcr(2))).await);
    let won = agreed(sites).await.unwrap();
    assert!(won == ghcr(1) || won == ghcr(2));
    // Saving the winner again settles the two into one, and once more changes nothing.
    assert!(keep(&c.local, RegistryLoginChange::Save(won.clone())).await);
    assert!(!keep(&c.local, RegistryLoginChange::Save(won.clone())).await);
    assert_eq!(agreed(sites).await, Some(won));

    // A later save replaces both, and one made knowing a removal outlives it.
    assert!(keep(&c.local, RegistryLoginChange::Save(ghcr(3))).await);
    assert_eq!(agreed(sites).await, Some(ghcr(3)));
    let gone = || RegistryLoginChange::Remove("ghcr.io".to_owned());
    assert!(keep(&a.local, gone()).await);
    assert_eq!(agreed(sites).await, None);
    assert!(!keep(&b.local, gone()).await);
    assert!(keep(&b.local, RegistryLoginChange::Save(ghcr(4))).await);
    assert_eq!(agreed(sites).await, Some(ghcr(4)));

    // A removal and a save that never heard of each other settle one way for all.
    assert!(keep(&a.local, gone()).await);
    assert!(keep(&b.local, RegistryLoginChange::Save(ghcr(5))).await);
    let settled = agreed(sites).await;
    assert!(settled.is_none() || settled == Some(ghcr(5)));

    // The Server that saved it leaves, and the login stays.
    assert!(keep(&b.local, RegistryLoginChange::Save(ghcr(6))).await);
    assert_eq!(agreed(sites).await, Some(ghcr(6)));
    forget(&a.local, b.local.record().id()).await;
    pull(&c, &a, None).await.unwrap();
    for site in [&a, &c] {
        let record = site.local.record();
        assert_eq!(record.registry_login("ghcr.io"), Some(&ghcr(6)));
    }
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

// Catches a joiner that would stop hearing of joins and removals at the first login it
// can't read, one already removed included, since the history keeps it.
#[tokio::test]
async fn a_joiner_that_cannot_read_a_registry_login_is_refused_once_one_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    let a = attached(entry(&dir.path().join("a"))).await;
    let older = || ployz_core::RegisterRequest {
        join_approval: None,
        join_confirmation: None,
        machine_id: MachineId::random(),
        assigned_subnet: Some("10.210.9.0/24".parse().unwrap()),
        initial_policy: Default::default(),
        name: MachineName::parse("older").unwrap(),
        storage: ployz_core::StorageChoice::None,
        public_key: ployz_core::WireGuardPublicKey([9; 32]),
        waypost_key: ployz_core::WaypostPublicKey([9; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        capabilities: vec![ployz_core::SET_CLUSTER_DOORS_CAPABILITY.to_owned()],
        first_key: None,
        adding_cli_approves: false,
    };
    let refused = async |local: &LocalMachine| {
        matches!(
            local.register(older()).await,
            Err(crate::machine::LocalMachineError::JoinerCannotReadLogins { .. })
        )
    };
    assert!(!refused(&a.local).await);
    assert!(keep(&a.local, RegistryLoginChange::Save(ghcr(1))).await);
    assert!(refused(&a.local).await);
    assert!(keep(&a.local, RegistryLoginChange::Remove("ghcr.io".to_owned())).await);
    assert!(refused(&a.local).await);
    a.router.shutdown().await.unwrap();
}

// Catches a login saved past a Server that can't read it, which would miss every later
// join and removal: one on an older release, off or not, and one never heard from.
#[tokio::test]
async fn a_registry_login_is_not_saved_until_every_server_can_read_it() {
    use crate::{
        machine::LocalMachineError as Refused,
        owners::{MachineView, ViewedMachines},
    };
    let Three { a, b, c, _dir } = Three::new().await;
    let [b_id, c_id] = [&b, &c].map(|site| site.local.record().id());
    let now = [ployz_core::SET_REGISTRY_LOGIN_CAPABILITY];
    let asked = |change, not_on_ployz| SetRegistryLoginRequest {
        change,
        not_on_ployz,
    };
    let save_for = async |view: ViewedMachines, host: &str| {
        let local = a.local.clone();
        let local = local.with_machine_view(Some(MachineView::fixed(view)));
        let login = SealedLogin {
            host: host.to_owned(),
            ..ghcr(1)
        };
        let saved = local.set_registry_login(asked(RegistryLoginChange::Save(login), false));
        saved.await.unwrap_err()
    };
    let save = async |view| save_for(view, "ghcr.io").await;
    let view = || ViewedMachines::from_assignments(&a.local.record());
    let node = |n: u8| MachineName::parse(format!("node-{n}")).unwrap();

    let refused = save(view().heard_from(b_id, &now).heard_from(c_id, &[])).await;
    assert!(
        matches!(&refused, Refused::ServersCannotReadLogins(older) if *older == [node(2)]),
        "{refused:?}"
    );
    let refused = save(view().heard_from(c_id, &now)).await;
    assert!(
        matches!(&refused, Refused::ServersNotHeard(silent) if *silent == [node(1)]),
        "{refused:?}"
    );
    // Every Server reads it, so only what this one needs to check the login is missing.
    let refused = save(view().heard_from(b_id, &now).heard_from(c_id, &now)).await;
    assert!(matches!(refused, Refused::DockerUnavailable), "{refused:?}");
    // Whoever asks, a registry this release doesn't know needs someone's word first.
    for host in ["reg.acme.test", "ghcr.io.acme.test", "evilazurecr.io"] {
        let refused = save_for(view(), host).await;
        assert!(
            matches!(&refused, Refused::RegistryNotVouched(named) if named == host),
            "{refused:?}"
        );
    }
    assert!(changes(&a.local).is_empty());

    // Nothing to remove takes no room, and a host is kept only as images name it.
    let remove = |host: &str| asked(RegistryLoginChange::Remove(host.to_owned()), false);
    assert!(!a.local.set_registry_login(remove("ghcr.io")).await.unwrap());
    for host in ["GHCR.io", "index.docker.io", "acme-x7q2.ployz.app"] {
        let refused = a.local.set_registry_login(remove(host)).await;
        assert!(matches!(refused, Err(Refused::NotARegistry(_))), "{host}");
    }
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

// Every later release reads these bytes, on disk and between Servers.
#[test]
fn a_registry_login_keeps_its_stored_text() {
    let sealed = ghcr(0).sealed;
    let text = serde_json::to_value(&sealed).unwrap();
    for (change, stored) in [
        (
            RegistryLoginChange::Save(ghcr(0)),
            serde_json::json!({ "registry_login": { "save": { "host": "ghcr.io", "sealed": text } } }),
        ),
        (
            RegistryLoginChange::Remove("ghcr.io".to_owned()),
            serde_json::json!({ "registry_login": { "remove": "ghcr.io" } }),
        ),
    ] {
        let value = Value::RegistryLogin(change);
        assert_eq!(serde_json::to_value(&value).unwrap(), stored);
        assert_eq!(serde_json::from_value::<Value>(stored).unwrap(), value);
    }
}

/// A Server of a later release: it offers `source`'s own history and `extra`, facts as raw
/// JSON this release may not read. Answers the IDs it was asked for.
async fn offered_by_newer(
    receiver: &Embedded,
    source: &LocalMachine,
    extra: &[String],
) -> (std::io::Result<bool>, Vec<[u8; 32]>) {
    use sha2::{Digest as _, Sha256};
    let record = source.record();
    let mut facts: std::collections::BTreeMap<[u8; 32], String> = record
        .history
        .facts
        .iter()
        .map(|fact| (id(fact), serde_json::to_string(fact).unwrap()))
        .collect();
    for raw in extra {
        facts.insert(Sha256::digest(raw).into(), raw.clone());
    }
    let known = receiver.local.record();
    // Fresh endpoints for both: the receiver's own remembers the source's real address.
    let bind = async |record: &LocalMachineRecord| {
        Endpoint::builder(presets::Minimal)
            .secret_key(key(record))
            .alpns(vec![visit::ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap()
    };
    let (ep, caller) = (bind(&record).await, bind(&known).await);
    let addr = EndpointAddr::new(ep.id()).with_ip_addr(*ep.bound_sockets().first().unwrap());
    let serve = async {
        let conn = ep.accept().await.unwrap().await.unwrap();
        let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
        let wait = std::time::Duration::from_secs(10);
        let _: serde_json::Value = visit::read(&mut rx, 1 << 20, wait).await.unwrap();
        let ids: Vec<_> = facts.keys().copied().collect();
        visit::send(&mut tx, &ids, 1 << 20).await.unwrap();
        let wanted: Vec<[u8; 32]> = visit::read(&mut rx, 1 << 20, wait).await.unwrap();
        for id in &wanted {
            let raw = serde_json::value::RawValue::from_string(facts[id].clone()).unwrap();
            let none = None::<iroh::Signature>;
            if visit::send(&mut tx, &(raw, none), 1 << 20).await.is_err() {
                break;
            }
        }
        let _ = tx.finish();
        let _ = tokio::time::timeout(wait, tx.stopped()).await;
        wanted
    };
    let mut reviewed = None;
    let from = owner(&record).unwrap();
    let asked = visit::pull(
        &receiver.local,
        &known,
        &caller,
        from,
        addr,
        None,
        &mut reviewed,
    );
    let answer = tokio::join!(asked, serve);
    tokio::join!(ep.close(), caller.close());
    answer
}

/// `name` as a raw fact whose value is `value` instead.
fn with_value(fact: &Fact, value: serde_json::Value) -> String {
    let mut raw = serde_json::to_value(fact).unwrap();
    raw["setting"]["value"] = value;
    raw.to_string()
}

// Catches one setting from a newer release hiding every join, removal and setting offered
// with it, and one being given up on: it is asked for again until this Server can read it.
#[tokio::test]
async fn a_setting_of_a_newer_kind_is_left_out_and_everything_else_lands() {
    let Three { a, b, c, _dir } = Three::new().await;
    a.local.set_cluster_name(name("acme")).await.unwrap();
    forget(&a.local, c.local.record().id()).await;
    let setting = changes(&a.local).pop().unwrap();
    let newer = with_value(
        &setting,
        serde_json::json!({ "weather": { "sunny": true } }),
    );

    let (taken, _) = offered_by_newer(&b, &a.local, std::slice::from_ref(&newer)).await;
    assert!(taken.unwrap());
    let record = b.local.record();
    assert_eq!(record.cluster_name(), Some(name("acme")));
    assert_eq!(denies(&b.local), denies(&a.local));
    assert_eq!(record.history.digest(), a.local.record().history.digest());

    let (taken, asked) = offered_by_newer(&b, &a.local, std::slice::from_ref(&newer)).await;
    assert!(!taken.unwrap());
    use sha2::{Digest as _, Sha256};
    assert_eq!(asked, [<[u8; 32]>::from(Sha256::digest(&newer))]);

    // What could end trust is never left out: nothing unread but a newer setting passes.
    let deny = serde_json::to_string(&denies(&a.local).pop().unwrap()).unwrap();
    let renamed = deny.replacen("\"deny\"", "\"deny_all\"", 1);
    let extended = deny.replacen("{\"deny\":{", "{\"deny\":{\"more\":1,", 1);
    for unread in [
        renamed,
        extended,
        with_value(&setting, serde_json::json!({ "name": 7 })),
        with_value(
            &setting,
            serde_json::json!({ "weather": 1, "name": "acme" }),
        ),
    ] {
        let (taken, _) = offered_by_newer(&b, &a.local, std::slice::from_ref(&unread)).await;
        assert!(taken.is_err(), "{unread}");
    }
    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}
