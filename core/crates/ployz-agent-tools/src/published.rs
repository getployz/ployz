//! Commands Ployz Cloud publishes as data. The catalog lists each one beside the
//! compiled tools and runs it as one step Cloud answers, so a host never tells them apart.

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use super::machine::{Kind, ToolDef};
use super::refusal::{Call, Refusal, ToolResult, Writes};
use super::step::{Ask, Gate, RequestKey, Step, Write, WriteSlot};

/// A command Cloud publishes, as its manifest describes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct PublishedCommand {
    /// The tool name; never a compiled tool's.
    pub name: String,
    #[ts(optional)]
    pub title: Option<String>,
    pub about: String,
    #[ts(type = "JsonValue")]
    pub input: Value,
    #[ts(type = "JsonValue")]
    pub output: Value,
    pub writes: bool,
    /// Running it may wait on a person.
    pub asks: bool,
    pub removes: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

/// One run of a published command: what Cloud's `run/{command}` takes. The same key
/// lands it once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct CommandRun {
    pub command: String,
    #[ts(type = "JsonValue")]
    pub input: Value,
    #[ts(type = "string")]
    pub key: RequestKey,
}

impl PublishedCommand {
    pub(crate) fn def(&self) -> ToolDef {
        let gate = if self.asks { Gate::Cloud } else { Gate::Never };
        let description = if self.asks {
            format!("{}. {}", self.about.trim_end_matches('.'), gate.sentence())
        } else {
            self.about.clone()
        };
        ToolDef {
            name: self.name.clone(),
            title: self.title.clone().unwrap_or_else(|| self.name.clone()),
            description,
            input_schema: self.input.clone(),
            output_schema: self.output.clone(),
            read_only: !self.writes,
            destructive: self.removes,
            idempotent: self.idempotent,
            open_world: self.open_world,
            gate,
        }
    }

    /// The one step that runs it: a read when it changes nothing, else the call's write.
    pub(crate) fn step(&self, input: &Value, call_key: &str) -> (Step, Kind) {
        let run = CommandRun {
            command: self.name.clone(),
            input: input.clone(),
            key: RequestKey::effective(None, call_key),
        };
        if self.writes {
            (WriteSlot::new().spend(Write::Command(run)), Kind::Write)
        } else {
            let asks = vec![Ask::Command(run)];
            (Step::Read { asks }, Kind::Read { count: 1 })
        }
    }

    /// Cloud's answer as the call's result. A refusal's retry repeats only the fields
    /// the command takes, so a key the caller made up is not echoed.
    pub(crate) fn answered(&self, input: &Value, answer: Result<Value, RpcError>) -> ToolResult {
        let mut error = match answer {
            Ok(output) => return ToolResult::Ok(output),
            Err(error) => error,
        };
        let mut told = |key: &str| {
            error
                .details
                .as_object_mut()
                .and_then(|details| details.remove(key))
        };
        let field = told("field").and_then(|field| field.as_str().map(str::to_owned));
        let expected = told("expected");
        // A Cloud that predates `writes` can't say what it wrote.
        let writes = told("writes")
            .and_then(|writes| serde_json::from_value(writes).ok())
            .unwrap_or(Writes::Unknown);
        if error.details.as_object().is_some_and(Map::is_empty) {
            error.details = Value::Null;
        }
        let takes = self.input.get("properties").and_then(Value::as_object);
        let repeated = (input.as_object().into_iter().flatten())
            .filter(|(key, _)| takes.is_some_and(|takes| takes.contains_key(*key)))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        ToolResult::Refused(Box::new(Refusal {
            field,
            expected,
            retry: Call::new(&self.name, Value::Object(repeated)),
            writes,
            details: error.details,
            ..Refusal::new(error.code, error.message)
        }))
    }
}

#[cfg(test)]
#[path = "published_tests.rs"]
mod tests;
