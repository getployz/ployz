use ployz_core::RpcErrorCode;
use ployz_core::config::InputRules;
use ployz_store::{Change, Edit, EnvironmentRef, SettingPath};
use serde_json::{Value, json};

use super::{Backend, Error, Store};
use crate::cloud::account::StoreCallError;
use crate::ui;
use ployz_core::Hint;

impl Store<'_> {
    pub(crate) fn retry_after_making_pending<T>(
        &self,
        environment: &EnvironmentRef,
        call: impl Fn() -> Result<T, StoreCallError>,
    ) -> Result<T, StoreCallError> {
        let refused = match call() {
            Err(StoreCallError::Refused(refused)) => refused,
            answered => return answered,
        };
        let Some(changes) = pending(&refused).map_err(StoreCallError::Stopped)? else {
            return Err(StoreCallError::Refused(refused));
        };
        if matches!(self.backend, Backend::Local(..)) {
            return Err(StoreCallError::Refused(refused));
        }
        let edit = Edit {
            environment: environment.clone(),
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
                sealed.remove("replace");
            }
        }
        self.try_edit(&edit)?;
        call()
    }
}

fn pending(refused: &ployz_core::RpcError) -> Result<Option<Vec<Change>>, Error> {
    if refused.code != RpcErrorCode::InvalidArgument {
        return Ok(None);
    }
    let Some(listed) = refused.details.get("pending").and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut changes = Vec::new();
    let mut answers = std::collections::BTreeMap::<String, String>::new();
    for item in listed {
        let field = |name: &str| item.get(name).and_then(Value::as_str);
        let (Some(service), Some(key)) = (field("service"), field("key")) else {
            return Ok(None);
        };
        let Ok(path) = SettingPath::parse(&format!("{service}.env.{key}")) else {
            return Ok(None);
        };
        let value = match field("generated") {
            Some(generated) => json!({ "secret": { "generate": generated } }),
            None => {
                let Some(input) = field("input") else {
                    return Ok(None);
                };
                let rules = item
                    .get("rules")
                    .and_then(|rules| serde_json::from_value::<InputRules>(rules.clone()).ok())
                    .unwrap_or_default();
                let answer = match answers.get(input) {
                    Some(answer) => answer.clone(),
                    None => {
                        let answer = typed(service, key, &rules)?;
                        answers.insert(input.to_owned(), answer.clone());
                        answer
                    }
                };
                json!({ "secret": answer })
            }
        };
        changes.push(Change::Set { path, value });
    }
    Ok((!changes.is_empty()).then_some(changes))
}

fn typed(service: &str, key: &str, rules: &InputRules) -> Result<String, Error> {
    let answer = ui::secret(
        &format!("{service}.{key}"),
        |why| {
            Error::secret_required(format!(
                "{service}.{key} needs a value, and Ployz can't ask for it, as {why}."
            ))
            .hint(Hint::Next(format!(
                "ployz set {service}.env.{key} --secret"
            )))
        },
        "Cancelled. Nothing deployed.",
    )?;
    rules
        .check(&answer)
        .map_err(|broken| Error::usage(format!("{service}.{key} {broken}. Nothing deployed.")))?;
    Ok(answer)
}
