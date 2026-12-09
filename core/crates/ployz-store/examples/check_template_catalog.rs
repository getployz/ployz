//! Installs every template in a built catalog the way Ployz does, so getployz/templates CI
//! refuses a template this commit of Ployz would refuse, with Ployz's own message.
//!
//! ```text
//! cargo run -p ployz-store --example check_template_catalog -- path/to/templates/dist
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use ployz_store::testing::catalog;

fn main() -> ExitCode {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: check_template_catalog <directory holding index.json>");
        return ExitCode::from(2);
    };
    let results = catalog::check(&dir);
    let mut refused = 0_usize;
    for (id, installed) in &results {
        match installed {
            Ok(()) => println!("ok      {id}"),
            Err(err) => {
                refused += 1;
                println!("refused {id}: {err}");
            }
        }
    }
    if refused == 0 {
        println!("Ployz installs all {} templates.", results.len());
        ExitCode::SUCCESS
    } else {
        println!("Ployz refuses {refused} of {} templates.", results.len());
        ExitCode::FAILURE
    }
}
