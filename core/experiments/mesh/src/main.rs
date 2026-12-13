use anyhow::Result;
use std::{env, path::Path};

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [cmd, root] = &args[..] else {
        anyhow::bail!("usage: ployz-mesh-lab COMMAND PRIVATE_DIRECTORY")
    };
    ployz_mesh_lab::cutover::run(cmd, Path::new(root))
}
