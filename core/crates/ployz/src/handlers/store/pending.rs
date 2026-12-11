use ployz_core::RpcErrorCode;
use ployz_store::{Change, Edit, SettingPath};
use serde_json::{Value, json};

use super::{Backend, Store, environment};
use crate::cloud::account::StoreCallError;

impl Store<'_> {
    /// `call`, once more after this CLI makes, seals and saves the Pending values its
    /// refusal lists: a template staged before the Organization had a Server leaves its
    /// generated secrets for the Deploy to make, so Cloud never sees one.
    pub(crate) fn making_pending<T>(
        &self,
        call: impl Fn() -> Result<T, StoreCallError>,
    ) -> Result<T, StoreCallError> {
        let refused = match call() {
            Err(StoreCallError::Refused(refused)) => refused,
            answered => return answered,
        };
        let Some(changes) = pending(&refused) else {
            return Err(StoreCallError::Refused(refused));
        };
        if matches!(self.backend, Backend::Local(..)) {
            return Err(StoreCallError::Refused(refused));
        }
        let edit = Edit {
            environment: environment(self.matches).map_err(StoreCallError::Stopped)?,
            expect: None,
            changes,
        };
        let mut edit = self
            .seal_edit(edit, None, |error| self.fail(error))
            .map_err(StoreCallError::Stopped)?;
        for change in &mut edit.changes {
            if let Change::Set { value, .. } = change
                && let Some(sealed) = value.get_mut("secret").and_then(Value::as_object_mut)
            {
                // Fills only a value still Pending, as a second Deploy filling it at once keeps the first's.
                sealed.remove("replace");
            }
        }
        self.try_edit(&edit)?;
        call()
    }
}

/// The changes that ask for each Pending value `refused` lists, or `None` when it
/// lists none.
fn pending(refused: &ployz_core::RpcError) -> Option<Vec<Change>> {
    if refused.code != RpcErrorCode::InvalidArgument {
        return None;
    }
    let listed = refused.details.get("pending")?.as_array()?;
    listed
        .iter()
        .map(|item| {
            let field = |name: &str| item.get(name).and_then(Value::as_str);
            let path =
                SettingPath::parse(&format!("{}.env.{}", field("service")?, field("key")?)).ok()?;
            Some(Change::Set {
                path,
                value: json!({ "secret": { "generate": field("generated")? } }),
            })
        })
        .collect::<Option<Vec<_>>>()
        .filter(|changes| !changes.is_empty())
}
