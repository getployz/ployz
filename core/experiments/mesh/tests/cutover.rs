use anyhow::{Context, Result, ensure};
use ployz_mesh_lab::{
    catalog::{self, Applied},
    cutover::{Peer, Plan},
    source::{Member, hash},
};
use rusqlite::Connection;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const IDS: [&str; 2] = [
    "11111111111111111111111111111111",
    "22222222222222222222222222222222",
];
const SECRET: &str = "private-certificate-only-on-this-machine";
const SEALED: &str = "opaque-sealed-envelope";

fn cli(path: &Path, cmd: &str) -> Command {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ployz-mesh-lab"));
    child.arg(cmd).arg(path);
    child
}

fn run(path: &Path, cmd: &str) -> Result<Vec<u8>> {
    let out = cli(path, cmd).output()?;
    ensure!(
        out.status.success(),
        "{cmd} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

fn refused(path: &Path, cmd: &str, message: &str) -> Result<()> {
    let out = cli(path, cmd).output()?;
    let error = String::from_utf8_lossy(&out.stderr);
    ensure!(
        !out.status.success() && error.contains(message),
        "expected {message}, got {error}"
    );
    Ok(())
}

fn interrupt(path: &Path, cmd: &str, edge: &str) -> Result<()> {
    let mut child = cli(path, cmd)
        .env("MESH_LAB_PAUSE", edge)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut marker = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut marker)?;
    ensure!(marker.trim() == edge, "{cmd} did not reach {edge}");
    refused(
        path,
        if cmd == "commit" { "abort" } else { cmd },
        "already in use",
    )?;
    child.kill()?;
    ensure!(child.wait()?.signal() == Some(9));
    Ok(())
}

struct Lab {
    cli: TempDir,
    servers: [PathBuf; 2],
    old: [String; 2],
}

impl Lab {
    fn new() -> Result<Self> {
        let cli = tempfile::tempdir()?;
        let root = cli.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
        let customer = serde_json::from_slice(&run(root, "init")?)?;
        let servers = IDS.map(|id| root.join(id));
        let mut peers = BTreeMap::new();
        for (index, (id, dir)) in IDS.into_iter().zip(&servers).enumerate() {
            fs::create_dir(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            let mesh = serde_json::from_slice(&run(dir, "init")?)?;
            let member = Member {
                id: id.into(),
                public_key: [index as u8 + 1; 32],
                subnet: format!("10.210.{index}.0/24"),
            };
            fs::write(dir.join("local.json"), serde_json::to_vec(&member)?)?;
            fs::write(dir.join("authority.digest"), hash(id.as_bytes()))?;
            peers.insert(
                id.to_owned(),
                Peer {
                    mesh,
                    addr: format!("127.0.0.1:510{index}").parse()?,
                    member,
                },
            );
        }
        let plan = Plan { customer, peers };
        let manifest = serde_json::to_vec(&plan)?;
        fs::write(root.join("plan.json"), &manifest)?;
        fs::create_dir(root.join("receipts"))?;
        for (index, dir) in servers.iter().enumerate() {
            fs::write(dir.join("plan.json"), &manifest)?;
            let db = Connection::open(dir.join("legacy.db"))?;
            db.execute_batch(include_str!(
                "../../../crates/ployzd-core/src/corrosion/schema.sql"
            ))?;
            db.execute_batch(
                "
              CREATE TABLE machines__crsql_pks(id TEXT);
              INSERT INTO machines__crsql_pks VALUES ('ffffffffffffffffffffffffffffffff');
              CREATE TABLE cluster__crsql_pks(key TEXT);
              INSERT INTO cluster__crsql_pks VALUES ('retired');
              CREATE TABLE certificates__crsql_pks(hostname TEXT);
              INSERT INTO certificates__crsql_pks VALUES ('old.test');
              INSERT INTO cluster VALUES ('signed-service:lab-production/web',1);",
            )?;
            db.execute("INSERT INTO cluster VALUES ('sealed',?1)", [SEALED])?;
            db.execute(
                "INSERT INTO certificates VALUES ('lab.test',?1)",
                [serde_json::to_string(SECRET)?],
            )?;
            for (id, peer) in &plan.peers {
                let mut info = serde_json::to_value(&peer.member)?;
                info.as_object_mut().context("member fields")?.extend([
                    ("name".to_owned(),format!("server-{}", peer.member.public_key[0]).into()),
                    ("labels".to_owned(),serde_json::json!({})),
                    ("accepts_ingress".to_owned(),true.into()),
                    ("accepts_builds".to_owned(),true.into()),
                    ("accepts_services".to_owned(),true.into()),
                    ("runtime".to_owned(), serde_json::json!({"management_identity":hex::encode(peer.member.public_key),"building":index != 0})),
                ]);
                db.execute(
                    "INSERT INTO machines (id, info) VALUES (?1,?2)",
                    (id, info.to_string()),
                )?;
            }
        }
        let old = servers
            .each_ref()
            .map(|d| hash(&fs::read(d.join("legacy.db")).unwrap()));
        Ok(Self { cli, servers, old })
    }

    fn collect(&self) -> Result<()> {
        for (id, server) in IDS.iter().zip(&self.servers) {
            run(server, "prepare")?;
            let before = fs::read(server.join("ready.json"))?;
            run(server, "prepare")?;
            assert_eq!(before, fs::read(server.join("ready.json"))?);
            fs::write(self.cli.path().join("receipts").join(id), before)?;
        }
        Ok(())
    }

    fn deliver(&self) -> Result<()> {
        let document = fs::read_to_string(self.cli.path().join("decision.json"))?;
        for server in &self.servers {
            for private in [SECRET, SEALED, "signed-service", "lab.test"] {
                assert!(!document.contains(private));
            }
            fs::write(server.join("incoming.json"), &document)?;
        }
        Ok(())
    }

    fn verify(&self) -> Result<()> {
        for (server, original) in self.servers.iter().zip(&self.old) {
            run(server, "install")?;
            run(server, "check")?;
            let path = server.join("current.db");
            let before = fs::read(&path)?;
            run(server, "install")?;
            assert_eq!(before, fs::read(&path)?);
            assert_eq!(&hash(&fs::read(server.join("legacy.db"))?), original);
            let db = Connection::open(path)?;
            let gone: i64 = db.query_row("SELECT count(*) FROM withdrawals", [], |r| r.get(0))?;
            assert_eq!(gone, 3);
            let kept: i64 = db.query_row(
                "SELECT value FROM cluster WHERE key='signed-service:lab-production/web'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(kept, 1);
            let cert: String = db.query_row("SELECT body FROM certificates", [], |r| r.get(0))?;
            assert_eq!(cert, serde_json::to_string(SECRET)?);
        }
        Ok(())
    }
}

#[test]
fn crash_at_each_durability_boundary_then_retry() -> Result<()> {
    for (command, edges) in [
        (
            "prepare",
            &[
                "import-synced",
                "staged",
                "temp-synced",
                "published",
                "ready",
            ][..],
        ),
        ("commit", &["temp-synced", "published", "decided"][..]),
        (
            "install",
            &["temp-synced", "published", "accepted", "activated"][..],
        ),
    ] {
        for edge in edges {
            let lab = Lab::new()?;
            if command == "prepare" {
                interrupt(&lab.servers[0], command, edge)?;
            }
            lab.collect()?;
            let owner = lab.cli.path();
            if command == "commit" {
                interrupt(owner, command, edge)?;
            }
            run(owner, "commit")?;
            refused(owner, "abort", "decision is final")?;
            lab.deliver()?;
            if command == "install" {
                interrupt(&lab.servers[0], command, edge)?;
                fs::remove_file(lab.servers[0].join("incoming.json"))?;
                if *edge == "temp-synced" {
                    lab.deliver()?;
                }
            }
            lab.verify()?;
        }
    }
    Ok(())
}

#[test]
fn disagreement_or_missing_participant_blocks_switch_and_abort_is_final() -> Result<()> {
    let lab = Lab::new()?;
    let owner = lab.cli.path();
    refused(owner, "commit", "No such file")?;
    let other = &lab.servers[1];
    let db = Connection::open(other.join("legacy.db"))?;
    db.execute("DELETE FROM machines__crsql_pks", [])?;
    lab.collect()?;
    refused(owner, "commit", "replicas disagree")?;
    refused(other, "commit", "only the customer")?;
    fs::copy(
        owner.join("receipts").join(IDS[0]),
        owner.join("receipts").join(IDS[1]),
    )?;
    assert!(run(owner, "commit").is_err());
    run(owner, "abort")?;
    lab.deliver()?;
    run(other, "install")?;
    refused(other, "check", "cancelled")?;
    refused(owner, "commit", "decision is final")?;
    assert!(!other.join("current.db").exists());
    Ok(())
}

#[test]
fn changed_roster_authority_or_staging_fails_closed() -> Result<()> {
    let lab = Lab::new()?;
    lab.collect()?;
    run(lab.cli.path(), "commit")?;
    lab.deliver()?;
    let [one, two] = &lab.servers;
    let db = Connection::open(one.join("legacy.db"))?;
    db.execute("DELETE FROM machines WHERE id=?1", [IDS[1]])?;
    refused(one, "install", "roster changed")?;
    let original = fs::read(two.join("authority.digest"))?;
    fs::write(two.join("authority.digest"), hash(b"new authority"))?;
    refused(two, "install", "receipt no longer matches")?;
    fs::write(two.join("authority.digest"), original)?;
    Connection::open(two.join("staged.db"))?.execute("DELETE FROM cluster", [])?;
    refused(two, "prepare", "prepared data changed")?;
    refused(two, "install", "receipt no longer matches")?;
    fs::remove_file(two.join("identity"))?;
    refused(two, "init", "lost identity")?;
    assert!(lab.servers.iter().all(|d| !d.join("current.db").exists()));
    Ok(())
}

fn active() -> Result<Lab> {
    let lab = Lab::new()?;
    lab.collect()?;
    run(lab.cli.path(), "commit")?;
    lab.deliver()?;
    lab.verify()?;
    Ok(lab)
}

#[test]
fn the_live_daemon_reopens_without_import_files_but_requires_its_identity() -> Result<()> {
    use ployzd_core::corrosion::ApiClient;

    let lab = active()?;
    let [one, two] = &lab.servers;
    let [local, other] = IDS.map(|id| ployz_core::MachineId::parse(id).unwrap());
    run(one, "provision")?;
    for name in ["legacy.db", "current.db", "plan.json", "decision.json"] {
        fs::rename(one.join(name), one.join(format!("{name}.saved")))?;
    }
    drop(ApiClient::open(one, local)?);
    assert!(ApiClient::open(one, other).is_err());
    fs::copy(two.join("identity"), one.join("identity"))?;
    assert!(ApiClient::open(one, local).is_err());
    Ok(())
}

#[test]
fn provisioning_restarts_without_reimporting_over_new_writes() -> Result<()> {
    for edge in ["temp-synced", "published"] {
        let lab = active()?;
        let [one, two] = &lab.servers;
        fs::write(two.join("authority.digest"), hash(b"new authority"))?;
        refused(two, "provision", "frozen source changed")?;
        interrupt(one, "provision", edge)?;
        run(one, "provision")?;
        let path = one.join(catalog::DATABASE);
        let mut db = catalog::connect(&path)?;
        catalog::edit(&mut db, |tx| {
            tx.execute("INSERT INTO cluster VALUES('name','preserved')", [])?;
            Ok(())
        })?;
        drop(db);
        run(one, "provision")?;
        let db = catalog::connect(&path)?;
        let saved: String =
            db.query_row("SELECT value FROM cluster WHERE key='name'", [], |r| {
                r.get(0)
            })?;
        assert_eq!(saved, "preserved");
        drop(db);
        fs::rename(&path, one.join("lost"))?;
        refused(one, "provision", "lost catalog")?;
    }
    Ok(())
}

#[test]
fn half_a_publication_cannot_move_a_route_or_forget_its_protection() -> Result<()> {
    let lab = active()?;
    let [one, two] = &lab.servers;
    let plan = Plan::load(one)?;
    let owner = &plan.own(one)?.member;
    let peer = &plan.own(two)?.member;
    for dir in [one, two] {
        run(dir, "provision")?;
    }
    let mut a = catalog::connect(&one.join(catalog::DATABASE))?;
    let mut b = catalog::connect(&two.join(catalog::DATABASE))?;
    let original = catalog::snapshot(&a, owner)?.1;
    let guard = "signed-service:lab-production/api";
    let name = |db: &Connection| {
        db.query_row("SELECT name FROM machines WHERE id=?1", [&owner.id], |r| {
            r.get::<_, String>(0)
        })
    };
    let before = name(&b)?;
    let change = |db: &mut Connection, new: &str| {
        catalog::edit(db, |tx| {
            tx.execute(
                "UPDATE machines SET info=json_set(info,'$.name',?2) WHERE id=?1",
                (&owner.id, new),
            )?;
            tx.execute("INSERT OR IGNORE INTO cluster VALUES(?1,1)", [guard])?;
            Ok(())
        })
    };
    change(&mut a, "renamed")?;
    let valid = catalog::snapshot(&a, owner)?.1;
    assert!(!serde_json::to_string(&valid)?.contains(SECRET));
    assert!(!serde_json::to_string(&valid)?.contains(SEALED));
    let mut partial = valid.clone();
    partial.remove("machine");
    assert_eq!(
        catalog::project(&mut b, owner, partial.clone())?,
        Applied::Pending
    );
    assert_eq!(name(&b)?, before);
    assert_eq!(
        catalog::project(&mut b, owner, valid.clone())?,
        Applied::Published
    );
    assert_eq!(name(&b)?, "renamed");
    assert_eq!(catalog::project(&mut b, owner, valid)?, Applied::Same);
    assert_eq!(catalog::project(&mut b, owner, partial)?, Applied::Pending);
    assert!(catalog::project(&mut b, owner, original).is_err());
    let retained = catalog::snapshot(&b, peer)?.1;
    assert!(serde_json::to_string(&retained)?.contains(guard));
    assert!(
        catalog::edit(&mut a, |tx| {
            tx.execute("DELETE FROM cluster WHERE key=?1", [guard])?;
            Ok(())
        })
        .is_err()
    );
    assert!(
        catalog::edit(&mut b, |tx| {
            tx.execute("DELETE FROM machines WHERE id=?1", [&owner.id])?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(name(&b)?, "renamed");
    Ok(())
}

#[test]
fn the_last_publication_keeps_a_certificate_when_its_author_leaves() -> Result<()> {
    let lab = Lab::new()?;
    let [mut author, mut peer] = install_pair(&lab)?;
    let plan = Plan::load(&lab.servers[0])?;
    let member = &plan.own(&lab.servers[0])?.member;
    catalog::only_local_writes(&author)?;
    catalog::edit(&mut author, |tx| {
        tx.execute(
            "INSERT INTO certificates VALUES('kept.test',json_object('v',1))",
            [],
        )?;
        Ok(())
    })?;
    catalog::edit(&mut author, |tx| {
        tx.execute("INSERT INTO removed VALUES(?1)", [&member.id])?;
        Ok(())
    })?;
    let last = catalog::snapshot(&author, member)?.1;
    catalog::project(&mut peer, member, last.clone())?;
    assert!(catalog::project(&mut peer, member, last).is_err());
    let saved: Option<i64> = peer.query_row(
        "SELECT max(json_extract(body,'$.v')) FROM certificates WHERE hostname='kept.test'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(saved, Some(1));
    Ok(())
}

#[test]
fn a_delayed_owner_cannot_publish_after_another_server_retired_it() -> Result<()> {
    let lab = Lab::new()?;
    let joined = "44444444444444444444444444444444";
    let registered = "55555555555555555555555555555555";
    for dir in &lab.servers {
        Connection::open(dir.join("legacy.db"))?.execute(
            "INSERT INTO cluster VALUES('FORGOTTEN:abc',?1),('forgotten-id:'||?2,?2)",
            (joined, registered),
        )?;
    }
    let [mut a, mut b] = install_pair(&lab)?;
    let [one, two] = &lab.servers;
    let plan = Plan::load(one)?;
    let left = &plan.own(one)?.member;
    let right = &plan.own(two)?.member;
    let imported = catalog::snapshot(&a, left)?.1;
    for id in [joined, registered, "ffffffffffffffffffffffffffffffff"] {
        assert!(imported.contains_key(&format!("r/{id}")));
    }
    let stale = catalog::snapshot(&b, right)?.1;
    let absent = "33333333333333333333333333333333";
    catalog::only_local_writes(&a)?;
    catalog::edit(&mut a, |tx| {
        tx.execute("INSERT INTO removed VALUES(?1)", [absent])?;
        Ok(())
    })?;
    catalog::project(&mut b, left, catalog::snapshot(&a, left)?.1)?;
    assert!(b.query_row(
        "SELECT EXISTS(SELECT 1 FROM removed WHERE id=?1)",
        [absent],
        |r| r.get::<_, bool>(0)
    )?);
    catalog::edit(&mut a, |tx| {
        tx.execute("INSERT INTO removed VALUES(?1)", [&right.id])?;
        Ok(())
    })?;
    assert!(catalog::project(&mut a, right, stale).is_err());
    let known: bool = a.query_row(
        "SELECT EXISTS(SELECT 1 FROM machines WHERE id=?1)",
        [&right.id],
        |r| r.get(0),
    )?;
    assert!(!known);
    Ok(())
}

#[test]
fn concurrent_names_converge_and_a_later_delete_survives_redelivery() -> Result<()> {
    let lab = active()?;
    let plan = Plan::load(&lab.servers[0])?;
    let [one, two] = &lab.servers;
    let left = &plan.own(one)?.member;
    let right = &plan.own(two)?.member;
    for dir in [one, two] {
        run(dir, "provision")?;
    }
    let mut a = catalog::connect(&one.join(catalog::DATABASE))?;
    let mut b = catalog::connect(&two.join(catalog::DATABASE))?;
    for (db, name) in [(&mut a, "001"), (&mut b, "23e3")] {
        catalog::edit(db, |tx| {
            tx.execute("INSERT INTO cluster VALUES('name',?1)", [name])?;
            tx.execute(
                "INSERT OR REPLACE INTO certificates VALUES('contested.test',json_object('v',?1))",
                [name],
            )?;
            Ok(())
        })?;
    }
    let one = catalog::snapshot(&a, left)?.1;
    let two = catalog::snapshot(&b, right)?.1;
    catalog::project(&mut b, left, one)?;
    catalog::project(&mut a, right, two)?;
    let current = |db: &Connection| {
        db.query_row("SELECT value FROM cluster WHERE key='name'", [], |r| {
            r.get::<_, String>(0)
        })
    };
    assert_eq!(current(&a)?, "23e3");
    assert_eq!(current(&a)?, current(&b)?);
    let next = catalog::snapshot(&a, left)?.1;
    catalog::edit(&mut b, |tx| {
        tx.execute(
            "DELETE FROM certificates WHERE hostname='contested.test'",
            [],
        )?;
        Ok(())
    })?;
    catalog::project(&mut a, right, catalog::snapshot(&b, right)?.1)?;
    catalog::project(&mut b, left, next)?;
    for db in [&a, &b] {
        assert!(!db.query_row(
            "SELECT EXISTS(SELECT 1 FROM certificates WHERE hostname='contested.test')",
            [],
            |r| r.get::<_, bool>(0)
        )?);
    }
    Ok(())
}

#[test]
fn the_local_daemon_cannot_change_a_binding_or_publish_someone_elses_rows() -> Result<()> {
    let lab = active()?;
    let [one, _] = &lab.servers;
    run(one, "provision")?;
    let mut db = catalog::connect(&one.join(catalog::DATABASE))?;
    catalog::only_local_writes(&db)?;
    let v = catalog::revision(&db)?;
    for (id, statement) in [
        (
            IDS[0],
            "UPDATE machines SET info=json_remove(info,'$.runtime.management_identity') WHERE id=?1",
        ),
        (
            IDS[1],
            "UPDATE machines SET info=json_set(info,'$.name','unbound') WHERE id=?1",
        ),
        (IDS[1], "INSERT INTO volumes VALUES(?1,'db','{}')"),
        (
            IDS[1],
            "INSERT INTO containers(id,container,machine_id) VALUES('unknown','{}',?1)",
        ),
        (
            IDS[0],
            "INSERT INTO cluster(key,value) VALUES('sealing_public_key',?1)",
        ),
    ] {
        assert!(
            catalog::edit(&mut db, |tx| {
                tx.execute("INSERT INTO cluster VALUES('name','partial')", [])?;
                tx.execute(statement, [id])?;
                Ok(())
            })
            .is_err()
        );
    }
    assert_eq!(catalog::revision(&db)?, v);
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM cluster WHERE key='name')",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

fn install_pair(lab: &Lab) -> Result<[Connection; 2]> {
    lab.collect()?;
    run(lab.cli.path(), "commit")?;
    lab.deliver()?;
    for dir in &lab.servers {
        run(dir, "install")?;
    }
    let [one, two] = &lab.servers;
    for dir in [one, two] {
        run(dir, "provision")?;
    }
    let a = catalog::connect(&one.join(catalog::DATABASE))?;
    let b = catalog::connect(&two.join(catalog::DATABASE))?;
    Ok([a, b])
}

#[test]
fn receipts_keep_the_first_admission_even_after_a_later_republication() -> Result<()> {
    let lab = Lab::new()?;
    let imported = "session-signed/imported";
    for dir in &lab.servers {
        Connection::open(dir.join("legacy.db"))?
            .execute("INSERT INTO cluster VALUES(?1,100)", [imported])?;
    }
    let [mut a, mut b] = install_pair(&lab)?;
    let plan = Plan::load(&lab.servers[0])?;
    let [one, two] = &lab.servers;
    let left = &plan.own(one)?.member;
    let right = &plan.own(two)?.member;
    catalog::edit(&mut a, |tx| {
        tx.execute("UPDATE cluster SET value=125 WHERE key=?1", [imported])?;
        tx.execute("DELETE FROM cluster WHERE key=?1", [imported])?;
        tx.execute("INSERT INTO cluster VALUES(?1,150)", [imported])?;
        Ok(())
    })?;
    let receipt = "session-version/test/proof";
    for (db, at) in [(&mut a, 100), (&mut b, 150)] {
        catalog::edit(db, |tx| {
            tx.execute("INSERT INTO cluster VALUES(?1,?2)", (receipt, at))?;
            Ok(())
        })?;
    }
    let one = catalog::snapshot(&a, left)?.1;
    let two = catalog::snapshot(&b, right)?.1;
    catalog::project(&mut b, left, one)?;
    catalog::project(&mut a, right, two)?;
    for db in [&a, &b] {
        for key in [receipt, imported] {
            let at: i64 = db.query_row("SELECT value FROM cluster WHERE key=?1", [key], |r| {
                r.get(0)
            })?;
            assert_eq!(at, 100);
        }
    }
    Ok(())
}

async fn publisher(dir: &Path, owner: &Member) -> Result<(waypost::Node, iroh::Endpoint)> {
    let ep = waypost::direct::endpoint(
        ployz_mesh_lab::cutover::key(dir)?,
        "127.0.0.1:0".parse()?,
        None,
    )
    .await?;
    let node = waypost::Node::attach_database(
        catalog::connect(&dir.join(catalog::DATABASE))?,
        &owner.id,
        ep.clone(),
    )?;
    Ok((node, ep))
}

#[tokio::test]
async fn neither_half_of_an_owners_store_can_be_rewound_on_its_own() -> Result<()> {
    let lab = active()?;
    let [one, _] = &lab.servers;
    let plan = Plan::load(one)?;
    let owner = &plan.own(one)?.member;
    run(one, "provision")?;
    let (node, ep) = publisher(one, owner).await?;
    let mut db = catalog::connect(&one.join(catalog::DATABASE))?;
    let old = catalog::snapshot(&db, owner)?.1;
    catalog::publish(owner, &node)?;
    db.execute_batch("CREATE TEMP TABLE earlier AS SELECT * FROM local")?;
    catalog::edit(&mut db, |tx| {
        tx.execute("INSERT INTO cluster VALUES('name','current')", [])?;
        Ok(())
    })?;
    let newer = catalog::publish(owner, &node)?;
    assert_eq!(catalog::publish(owner, &node)?, newer);
    let current = catalog::snapshot(&db, owner)?.1;
    db.execute_batch(
        "UPDATE local SET advertised=(SELECT advertised FROM earlier);
                      UPDATE versions SET revision=1 WHERE owner=(SELECT id FROM local);
                      DELETE FROM cluster WHERE key='name';
                      DELETE FROM facts WHERE name='name'",
    )?;
    assert!(catalog::publish(owner, &node).is_err());
    for sql in [
        "INSERT INTO cluster VALUES('name','rewound')",
        "INSERT INTO cluster VALUES('doors','[]')",
    ] {
        catalog::edit(&mut db, |tx| {
            tx.execute(sql, [])?;
            Ok(())
        })?;
    }
    assert!(catalog::revision(&db)? > newer);
    assert!(catalog::publish(owner, &node).is_err());
    db.execute(
        "UPDATE local SET advertised=?1",
        [current.get("summary").context("published summary")?],
    )?;
    node.replace(catalog::TOPIC, &old)?;
    assert!(catalog::publish(owner, &node).is_err());
    ep.close().await;
    Ok(())
}

#[test]
fn an_unreadable_volume_prevents_a_receipt_before_commit() -> Result<()> {
    let lab = Lab::new()?;
    for dir in &lab.servers {
        Connection::open(dir.join("legacy.db"))?
            .execute("INSERT INTO cluster VALUES('doors',NULL)", [])?;
    }
    let owner = &lab.servers[0];
    let db = Connection::open(owner.join("legacy.db"))?;
    db.execute(
        "INSERT INTO volumes VALUES(?1,'db','{\"broken\":true}')",
        [IDS[0]],
    )?;
    drop(db);
    refused(owner, "prepare", "unreadable volume")?;
    assert!(!owner.join("ready.json").exists());
    Connection::open(owner.join("legacy.db"))?.execute("UPDATE volumes SET volume='{}'", [])?;
    lab.collect()?;
    run(lab.cli.path(), "commit")?;
    lab.deliver()?;
    run(owner, "install")?;
    run(owner, "provision")?;
    let mut db = catalog::connect(&owner.join(catalog::DATABASE))?;
    let plan = Plan::load(owner)?;
    let member = &plan.own(owner)?.member;
    assert_eq!(
        catalog::snapshot(&db, member)?
            .1
            .get("v/db")
            .map(String::as_str),
        Some("{}")
    );
    catalog::edit(&mut db, |tx| {
        tx.execute("DELETE FROM volumes WHERE name='db'", [])?;
        Ok(())
    })?;
    let (_, entries) = catalog::snapshot(&db, member)?;
    assert!(!entries.contains_key("v/db"));
    assert!(!entries.contains_key("f/cluster/doors"));
    Ok(())
}

#[tokio::test]
async fn restart_preserves_the_last_publication_and_advances_past_new_edits() -> Result<()> {
    let lab = active()?;
    let [dir, _] = &lab.servers;
    let plan = Plan::load(dir)?;
    let owner = &plan.own(dir)?.member;
    run(dir, "provision")?;
    let mut db = catalog::connect(&dir.join(catalog::DATABASE))?;
    let (node, ep) = publisher(dir, owner).await?;
    let revision = catalog::publish(owner, &node)?;
    let header = node.get(&owner.id, catalog::TOPIC, "summary")?.unwrap();
    drop(node);
    ep.close().await;
    let (node, ep) = publisher(dir, owner).await?;
    assert_eq!(catalog::publish(owner, &node)?, revision);
    assert_eq!(
        node.get(&owner.id, catalog::TOPIC, "summary")?,
        Some(header.clone())
    );
    drop(node);
    ep.close().await;
    catalog::edit(&mut db, |tx| {
        tx.execute("INSERT INTO cluster VALUES('name','second')", [])?;
        Ok(())
    })?;
    let (node, ep) = publisher(dir, owner).await?;
    assert!(catalog::publish(owner, &node)? > revision);
    assert!(
        node.get(&owner.id, catalog::TOPIC, "summary")?
            .unwrap()
            .version
            > header.version
    );
    assert!(
        node.get(&owner.id, catalog::TOPIC, "f/cluster/name")?
            .unwrap()
            .value
            .contains("second")
    );
    ep.close().await;
    Ok(())
}

#[tokio::test]
async fn a_refused_inventory_does_not_prevent_later_valid_publications() -> Result<()> {
    let lab = active()?;
    let [dir, _] = &lab.servers;
    let plan = Plan::load(dir)?;
    let owner = &plan.own(dir)?.member;
    run(dir, "provision")?;
    let (node, ep) = publisher(dir, owner).await?;
    let mut db = catalog::connect(&dir.join(catalog::DATABASE))?;
    catalog::publish(owner, &node)?;
    let before = node.get(&owner.id, catalog::TOPIC, "summary")?;
    let update = |db: &mut Connection, value: &str| {
        catalog::edit(db, |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO cluster VALUES('proxy:'||(SELECT id FROM local),?1)",
                [value],
            )?;
            Ok(())
        })
    };
    let revision = catalog::revision(&db)?;
    let large = "x".repeat(4 << 20);
    for edit in [
        update(&mut db, &large),
        catalog::edit(&mut db, |tx| {
            tx.execute(
                "UPDATE machines SET info=json_set(info,'$.labels.inventory',?1) WHERE id=?2",
                (&large, &owner.id),
            )?;
            Ok(())
        }),
    ] {
        assert!(edit.unwrap_err().to_string().contains("oversize"));
    }
    assert_eq!(catalog::revision(&db)?, revision);
    assert_eq!(catalog::publish(owner, &node)?, revision);
    assert_eq!(node.get(&owner.id, catalog::TOPIC, "summary")?, before);
    update(&mut db, "small")?;
    catalog::publish(owner, &node)?;
    let current = node.get(&owner.id, catalog::TOPIC, "summary")?;
    assert_ne!(current, before);
    ep.close().await;
    Ok(())
}

#[test]
fn preparation_refuses_an_inventory_that_would_never_reach_peers() -> Result<()> {
    let lab = Lab::new()?;
    let owner = &lab.servers[0];
    let db = Connection::open(owner.join("legacy.db"))?;
    db.execute(
        "UPDATE machines SET info=json_set(info,'$.labels.inventory',?1) WHERE id=?2",
        (&"x".repeat(4 << 20), IDS[0]),
    )?;
    drop(db);
    refused(owner, "prepare", "oversize")?;
    assert!(!owner.join("ready.json").exists());
    Ok(())
}

#[test]
fn an_installed_backup_destination_survives_its_owner_and_cannot_change_generation() -> Result<()> {
    use ployz_core::{
        PlatformPurpose, SealingPublicKey,
        authority::{BucketApproval, BucketRecord, Signed, Signer, SignerKey, Timestamp, bucket},
    };
    let lab = Lab::new()?;
    let cluster = SealingPublicKey::from_bytes([7; 32]);
    for dir in &lab.servers {
        Connection::open(dir.join("legacy.db"))?.execute(
            "INSERT INTO cluster VALUES('sealing_public_key',?1)",
            [cluster.to_string()],
        )?;
    }
    let [mut a, mut b] = install_pair(&lab)?;
    let [one, two] = &lab.servers;
    let plan = Plan::load(one)?;
    let left = &plan.own(one)?.member;
    let right = &plan.own(two)?.member;
    let signer = Signer::from_seed(&[5; 32]);
    let record = BucketRecord {
        cluster,
        generation: 7,
        endpoint: "https://bucket.test".parse()?,
        bucket: "backups".into(),
        region: "auto".into(),
        credentials: ployz_core::seal_platform(
            &cluster,
            PlatformPurpose::BackupBucket,
            b"fixture",
        )?,
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(signer.public().into()),
    };
    let approval = BucketApproval::Signed(Signed::sign(&record, &signer)?);
    let digest = bucket::installed(&approval, cluster)?.digest;
    let key = format!("backup_bucket/{:020}/{digest}", record.generation);
    let value = serde_json::to_string(&approval)?;
    let install = |db: &mut Connection, key: &str, body: &str| {
        catalog::edit(db, |tx| {
            tx.execute("INSERT INTO cluster VALUES(?1,?2)", (key, body))?;
            Ok(())
        })
    };
    let other = BucketRecord {
        cluster: SealingPublicKey::from_bytes([6; 32]),
        ..record
    };
    let foreign = BucketApproval::Signed(Signed::sign(&other, &signer)?);
    let digest_elsewhere = bucket::installed(&foreign, other.cluster)?.digest;
    assert!(
        install(
            &mut a,
            &catalog::backup_key(other.generation, digest_elsewhere),
            &serde_json::to_string(&foreign)?,
        )
        .is_err()
    );
    install(&mut a, &key, &value)?;
    let published = catalog::snapshot(&a, left)?.1;
    drop(a);
    catalog::project(&mut b, left, published.clone())?;
    drop(b);
    let mut b = catalog::connect(&two.join(catalog::DATABASE))?;
    assert_eq!(catalog::project(&mut b, left, published)?, Applied::Same);
    assert!(install(&mut b, &format!("backup_bucket/{:020}/{digest}", 8), &value).is_err());
    assert!(
        catalog::edit(&mut b, |tx| {
            tx.execute("DELETE FROM cluster WHERE key=?1", [&key])?;
            Ok(())
        })
        .is_err()
    );
    let stored: String = b.query_row("SELECT value FROM cluster WHERE key=?1", [&key], |r| {
        r.get(0)
    })?;
    assert_eq!(stored, value);
    assert!(
        catalog::snapshot(&b, right)?
            .1
            .contains_key(&format!("f/cluster/{key}"))
    );
    Ok(())
}
