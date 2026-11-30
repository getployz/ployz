use clap::ArgMatches;

use super::super::Error;
use crate::cli::Rerun;
use crate::ui::{self, Tree, Unasked};

/// `--confirm` typed `name`, or a person typed it at the prompt after seeing
/// `unconfirmed`'s loss tree. Anywhere else its refusal, naming why nothing asked, is the
/// error; a different `--confirm` is a usage error naming `retry`.
pub(in crate::handlers) fn confirm<R: FnOnce(Unasked) -> Error>(
    matches: &ArgMatches,
    name: &str,
    what: &str,
    retry: Rerun,
    unconfirmed: impl FnOnce() -> Result<(R, Tree), Error>,
) -> Result<(), Error> {
    match matches.get_one::<String>("confirm") {
        Some(typed) if typed == name => Ok(()),
        Some(typed) => Err(Error::usage(format!(
            "--confirm {} does not match {what} {name}. No changes made.",
            typed.escape_debug()
        ))
        .hint(retry)),
        None => {
            let (refusal, loss) = unconfirmed()?;
            if ui::can_prompt() {
                ui::note_inline(&loss);
            }
            ui::confirm_name(name, refusal, "Cancelled. Nothing was removed.")
        }
    }
}
