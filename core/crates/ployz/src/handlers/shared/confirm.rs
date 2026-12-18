use clap::ArgMatches;

use super::super::Error;
use crate::ui::{self, Tree, Unasked};

/// `--yes`, or a person said yes at the prompt after seeing `unconfirmed`'s loss tree
/// and `question`. Anywhere else its refusal, naming why nothing asked, is the error.
pub(in crate::handlers) fn confirm<R: FnOnce(Unasked) -> Error>(
    matches: &ArgMatches,
    question: &str,
    unconfirmed: impl FnOnce() -> Result<(R, Tree), Error>,
) -> Result<(), Error> {
    if crate::yes::said(matches) {
        return Ok(());
    }
    let (refusal, loss) = unconfirmed()?;
    if ui::unasked().is_none() || !ui::json() {
        ui::note_inline(&loss);
    }
    ui::confirm(question, refusal, "Cancelled. Nothing was removed.")
}
