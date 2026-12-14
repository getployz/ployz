//! Single-use customer decision. Each machine pins the same plan over a
//! supervised local channel before accepting receipts or a decision.
use crate::source::{self, Member, hash};
use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub mesh: EndpointId,
    pub addr: SocketAddr,
    pub member: Member,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub customer: EndpointId,
    pub peers: BTreeMap<String, Peer>,
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Ready {
    plan: String,
    machine: String,
    shared: String,
    original: String,
    import: String,
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
enum Decision {
    Abort(String),
    Commit(BTreeMap<String, Signed<Ready>>),
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Signed<T> {
    body: T,
    signature: Signature,
}

pub fn run(cmd: &str, dir: &Path) -> Result<()> {
    let lock = File::open(dir)?;
    let meta = lock.metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "use a private directory"
    );
    lock.try_lock().context("directory already in use")?;
    if cmd == "init" {
        println!("{}", serde_json::to_string(&init(dir)?)?);
        return Ok(());
    }
    let plan = Plan::load(dir)?;
    match cmd {
        "prepare" => plan.prepare(dir),
        "commit" => plan.decide(dir, true),
        "abort" => plan.decide(dir, false),
        "install" => plan.install(dir),
        "provision" => crate::catalog::provision(dir, &plan),
        "check" => plan.verify_active(dir),
        _ => anyhow::bail!("unknown command"),
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn checkpoint(edge: &str) -> Result<()> {
    if std::env::var("MESH_LAB_PAUSE").as_deref() == Ok(edge) {
        println!("{edge}");
        io::stdout().flush()?;
        io::stdin().read_line(&mut String::new())?;
    }
    Ok(())
}

fn sync(dir: &Path) -> Result<()> {
    Ok(File::open(dir)?.sync_all()?)
}

pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing parent")?;
    let tmp = dir.join(".writing");
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    checkpoint("temp-synced")?;
    fs::rename(tmp, path)?;
    checkpoint("published")?;
    sync(dir)
}

pub fn key(dir: &Path) -> Result<SecretKey> {
    let bytes = fs::read(dir.join("identity"))?;
    Ok(SecretKey::from_bytes(bytes.as_slice().try_into()?))
}

fn init(dir: &Path) -> Result<EndpointId> {
    let path = dir.join("identity");
    if !path.try_exists()? {
        ensure!(
            !dir.join("plan.json").try_exists()?,
            "lost identity requires supervised recovery"
        );
        write(&path, &SecretKey::generate().to_bytes())?;
    }
    Ok(key(dir)?.public())
}

fn sign<T: Serialize>(key: &SecretKey, body: T, purpose: &str) -> Result<Signed<T>> {
    let signature = key.sign(&serde_json::to_vec(&(purpose, &body))?);
    Ok(Signed { body, signature })
}

impl<T: Serialize> Signed<T> {
    fn verify(&self, key: EndpointId, purpose: &str) -> Result<()> {
        Ok(key.verify(
            &serde_json::to_vec(&(purpose, &self.body))?,
            &self.signature,
        )?)
    }
}

const IMPORT: &str = "ployz/mesh-lab/1/ready";
const SWITCH: &str = "ployz/mesh-lab/1/decision";

impl Plan {
    pub fn load(dir: &Path) -> Result<Self> {
        let plan: Self = read(&dir.join("plan.json"))?;
        ensure!(!plan.peers.is_empty(), "empty migration");
        let mut keys = BTreeSet::from([plan.customer]);
        let mut addresses = BTreeSet::new();
        for (id, peer) in &plan.peers {
            ployz_core::MachineId::parse(id)?;
            ensure!(
                id == &peer.member.id && keys.insert(peer.mesh) && addresses.insert(peer.addr),
                "ambiguous peer"
            );
        }
        Ok(plan)
    }

    pub(crate) fn digest(&self) -> Result<String> {
        Ok(hash(&serde_json::to_vec(self)?))
    }

    pub fn own(&self, dir: &Path) -> Result<&Peer> {
        let public = key(dir)?.public();
        self.peers
            .values()
            .find(|peer| peer.mesh == public)
            .context("unbound identity")
    }

    fn inspect(&self, dir: &Path, db: &Path) -> Result<Ready> {
        let machine = &self.own(dir)?.member;
        let old = dir.join("legacy.db");
        let members = source::roster(&old)?;
        ensure!(
            members.len() == self.peers.len()
                && members.iter().all(|(id, member)| {
                    self.peers.get(id).is_some_and(|p| p.member == *member)
                }),
            "roster changed"
        );
        let local: Member = read(&dir.join("local.json"))?;
        ensure!(local == *machine, "wrong local machine");
        let old_hash = hash(&fs::read(&old)?);
        let authority = fs::read(dir.join("authority.digest"))?;
        ensure!(!authority.is_empty(), "missing authority");
        Ok(Ready {
            plan: self.digest()?,
            machine: machine.id.clone(),
            shared: source::shared_fact_digest(db)?,
            original: hash(&serde_json::to_vec(&(old_hash, authority))?),
            import: hash(&fs::read(db)?),
        })
    }

    fn prepare(&self, dir: &Path) -> Result<()> {
        let staged = dir.join("staged.db");
        let receipt = dir.join("ready.json");
        ensure!(
            !dir.join("decision.json").try_exists()?,
            "decision is already durable"
        );
        if receipt.try_exists()? {
            let existing: Signed<Ready> = read(&receipt)?;
            existing.verify(key(dir)?.public(), IMPORT)?;
            ensure!(
                existing.body == self.inspect(dir, &staged)?,
                "prepared data changed"
            );
            return sync(dir);
        }
        let temp = dir.join("import.tmp");
        let before = self.inspect(dir, &dir.join("legacy.db"))?;
        source::stage(&dir.join("legacy.db"), &temp, &before.machine, self)?;
        sync(&temp)?;
        checkpoint("import-synced")?;
        fs::rename(temp, &staged)?;
        sync(dir)?;
        checkpoint("staged")?;
        let ready = self.inspect(dir, &staged)?;
        ensure!(
            before.original == ready.original && before.shared == ready.shared,
            "changed while preparing"
        );
        let signed = sign(&key(dir)?, ready, IMPORT)?;
        write(&receipt, &serde_json::to_vec(&signed)?)?;
        checkpoint("ready")
    }

    fn check(&self, decision: &Decision) -> Result<()> {
        let expected = self.digest()?;
        match decision {
            Decision::Abort(plan) => ensure!(plan == &expected, "wrong cancellation"),
            Decision::Commit(receipts) => {
                ensure!(receipts.keys().eq(self.peers.keys()), "incomplete receipts");
                let mut shared = BTreeSet::new();
                for (id, signed) in receipts {
                    signed.verify(self.peers.get(id).context("unknown signer")?.mesh, IMPORT)?;
                    ensure!(
                        signed.body.plan == expected && signed.body.machine == *id,
                        "wrong receipt"
                    );
                    shared.insert(&signed.body.shared);
                }
                ensure!(
                    shared.len() == 1,
                    "replicas disagree on shared facts or withdrawals"
                );
            }
        }
        Ok(())
    }

    fn decide(&self, dir: &Path, commit: bool) -> Result<()> {
        let signer = key(dir)?;
        ensure!(
            signer.public() == self.customer,
            "only the customer can decide"
        );
        let path = dir.join("decision.json");
        if path.try_exists()? {
            let signed: Signed<Decision> = read(&path)?;
            signed.verify(self.customer, SWITCH)?;
            self.check(&signed.body)?;
            ensure!(
                matches!(signed.body, Decision::Commit(_)) == commit,
                "decision is final"
            );
            return sync(dir);
        }
        let decision = if commit {
            let mut ready = BTreeMap::new();
            for id in self.peers.keys() {
                ready.insert(id.clone(), read(&dir.join("receipts").join(id))?);
            }
            Decision::Commit(ready)
        } else {
            Decision::Abort(self.digest()?)
        };
        self.check(&decision)?;
        let signed = sign(&signer, decision, SWITCH)?;
        write(&path, &serde_json::to_vec(&signed)?)?;
        checkpoint("decided")
    }

    fn install(&self, dir: &Path) -> Result<()> {
        let path = dir.join("decision.json");
        let decided = path.try_exists()?;
        let signed: Signed<Decision> = if decided {
            read(&path)?
        } else {
            read(&dir.join("incoming.json"))?
        };
        signed.verify(self.customer, SWITCH)?;
        self.check(&signed.body)?;
        let live = dir.join("current.db");
        let staged = dir.join("staged.db");
        match &signed.body {
            Decision::Abort(_) => {
                ensure!(!live.try_exists()?, "active installation");
                if !decided {
                    write(&path, &serde_json::to_vec(&signed)?)?;
                }
                println!("aborted");
            }
            Decision::Commit(receipts) => {
                let active = live.try_exists()?;
                let ready = self.inspect(dir, if active { &live } else { &staged })?;
                ensure!(
                    receipts
                        .get(&ready.machine)
                        .is_some_and(|receipt| receipt.body == ready),
                    "receipt no longer matches"
                );
                if !decided {
                    write(&path, &serde_json::to_vec(&signed)?)?;
                }
                checkpoint("accepted")?;
                if !active {
                    fs::rename(&staged, &live)?;
                    checkpoint("activated")?;
                }
                sync(dir)?;
                println!("active");
            }
        }
        Ok(())
    }

    fn receipt(&self, dir: &Path) -> Result<Ready> {
        let signed: Signed<Decision> = read(&dir.join("decision.json"))?;
        signed.verify(self.customer, SWITCH)?;
        self.check(&signed.body)?;
        let Decision::Commit(mut receipts) = signed.body else {
            anyhow::bail!("cancelled")
        };
        let local = &self.own(dir)?.member.id;
        Ok(receipts
            .remove(local)
            .context("no receipt for this Machine")?
            .body)
    }

    pub(crate) fn verify_frozen(&self, dir: &Path) -> Result<()> {
        ensure!(
            self.receipt(dir)? == self.inspect(dir, &dir.join("current.db"))?,
            "frozen source changed"
        );
        Ok(())
    }

    pub fn verify_active(&self, dir: &Path) -> Result<()> {
        ensure!(
            self.receipt(dir)?.import == hash(&fs::read(dir.join("current.db"))?),
            "different imported data"
        );
        Ok(())
    }
}
