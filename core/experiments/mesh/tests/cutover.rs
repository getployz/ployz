use anyhow::{Result, ensure};
use ployz_mesh_lab::{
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
              INSERT INTO machines__crsql_pks VALUES ('removed');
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
                info["runtime"] = index.into();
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
