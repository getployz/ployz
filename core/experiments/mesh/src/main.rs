use anyhow::{Context, Result, ensure};
use ployz_mesh_lab::cutover::{self, Plan};
use std::{env, fs::File, os::unix::fs::PermissionsExt, path::Path};

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [cmd, root] = &args[..] else {
        anyhow::bail!("usage: ployz-mesh-lab COMMAND PRIVATE_DIRECTORY")
    };
    let dir = Path::new(root);
    let lock = File::open(dir)?;
    let meta = lock.metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "use a private directory"
    );
    lock.try_lock().context("directory already in use")?;
    if cmd == "init" {
        println!("{}", serde_json::to_string(&cutover::init(dir)?)?);
        return Ok(());
    }
    let plan = Plan::load(dir)?;
    match cmd.as_str() {
        "prepare" => plan.prepare(dir),
        "commit" => plan.decide(dir, true),
        "abort" => plan.decide(dir, false),
        "install" => plan.install(dir),
        "provision" => ployz_mesh_lab::catalog::provision(dir, &plan),
        "check" => plan.verify_active(dir),
        "serve" => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ployz_mesh_lab::mesh::serve(&plan, dir)),
        _ => anyhow::bail!("unknown command"),
    }
}
