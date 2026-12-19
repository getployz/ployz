//! The step machine. A tool is a plan replayed from the start on every resume:
//! each read, write or wait it reaches either takes its recorded answers or
//! stops the run with the step that gets them. Replay keeps a plan straight-line
//! code while [`State`] stays plain data a host can store between steps.

use ployz_core::decode::{DecodeError, decode};
use ployz_core::{RpcError, RpcErrorCode};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use super::published::PublishedCommand;
use super::refusal::{Call, Refusal, ToolResult, Writes, did_you_mean};
use super::schema::{self, FieldPath};
use super::step::{Gate, RequestKey, Step};

/// A call between steps: what it was asked and every answer so far.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    tool: String,
    input: Value,
    call_key: String,
    rounds: Vec<Round>,
    pending: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published: Option<PublishedCommand>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Round {
    kind: Kind,
    answers: Vec<Result<Value, RpcError>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Kind {
    Read { count: usize },
    Write,
    Wait { ms: u32, count: usize },
}

impl Kind {
    const fn answers(self) -> usize {
        match self {
            Self::Read { count } | Self::Wait { count, .. } => count,
            Self::Write => 1,
        }
    }
}

/// One tool: its input type, how it describes itself, and its plan.
pub(crate) trait Tool: DeserializeOwned + JsonSchema {
    const NAME: &'static str;
    /// A short label for people, in sentence case: `Show Service logs`.
    const TITLE: &'static str;
    const DESCRIPTION: &'static str;
    const GATE: Gate = Gate::Never;

    /// It reaches past Ployz and the member's servers: GitHub, public DNS, or
    /// an address on the internet.
    const OPEN_WORLD: bool = false;

    /// A complete input that decodes.
    fn example() -> Value;

    /// The answer, read without asking anything.
    fn plan(self) -> Result<Value, Box<Refusal>>;
}

/// What a model is told about one tool.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct ToolDef {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
    pub gate: Gate,
}

/// One registered tool, as plain functions so the table is `const`.
pub(crate) struct Entry {
    pub(crate) name: &'static str,
    pub(crate) def: fn() -> ToolDef,
    pub(crate) example: fn() -> Value,
    run: fn(&Value) -> Result<Value, Box<Refusal>>,
}

pub(crate) const fn entry<T: Tool>() -> Entry {
    Entry {
        name: T::NAME,
        def: def::<T>,
        example: T::example,
        run: run::<T>,
    }
}

fn def<T: Tool>() -> ToolDef {
    ToolDef {
        name: T::NAME.to_owned(),
        title: T::TITLE.to_owned(),
        description: format!("{} {}", T::DESCRIPTION, T::GATE.sentence())
            .trim_end()
            .to_owned(),
        input_schema: schema::input::<T>(),
        output_schema: json!({ "type": "object" }),
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: T::OPEN_WORLD,
        gate: T::GATE,
    }
}

fn run<T: Tool>(input: &Value) -> Result<Value, Box<Refusal>> {
    if let Some((field, reason)) = schema::out_of_range(&schema::input::<T>(), input) {
        return Err(Box::new(Refusal::invalid(
            format!("This input does not fit: {reason}"),
            &field.to_string(),
        )));
    }
    let decoded =
        decode::<T>(input).map_err(|error| match unknown_tool_key::<T>(&error, input) {
            Some(key) => {
                let named = format!("unknown field {key}");
                let reason = error.reason().replacen("unknown field", &named, 1);
                Box::new(Refusal::invalid(
                    format!("This input does not fit: {reason}"),
                    &key,
                ))
            }
            None => Box::new(Refusal::invalid(
                format!("This input does not fit: {}", error.reason()),
                &declared(&schema::input::<T>(), error.path().unwrap_or_default()).to_string(),
            )),
        })?;
    decoded.plan()
}

/// The longest start of `path` that `schema` names, so a map key, which is the
/// caller's text, leaves only its map: `files.<name>` is `files`.
fn declared(schema: &Value, path: &str) -> FieldPath {
    let mut named = FieldPath::default();
    let mut node = schema;
    let mut rest = path;
    while !rest.is_empty() {
        if let Some(index) = rest.strip_prefix('[') {
            let Some((digits, after)) = index.split_once(']') else {
                break;
            };
            let Some(items) = node.get("items") else {
                break;
            };
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                break;
            }
            let Ok(position) = digits.parse() else {
                break;
            };
            named.push_index(position);
            (node, rest) = (items, after);
            continue;
        }
        let key = match named.is_empty() {
            true => rest,
            false => match rest.strip_prefix('.') {
                Some(key) => key,
                None => break,
            },
        };
        let found = properties(node)
            .into_iter()
            .filter(|(name, _)| {
                key.strip_prefix(name.as_str())
                    .is_some_and(|after| after.is_empty() || after.starts_with(['.', '[']))
            })
            .max_by_key(|(name, _)| name.len());
        let Some((name, inner)) = found else {
            break;
        };
        named.push_key(name);
        (node, rest) = (inner, &key[name.len()..]);
    }
    named
}

/// The properties `schema` declares, in it or any of its alternatives.
fn properties(schema: &Value) -> Vec<(&String, &Value)> {
    let mut found: Vec<_> = schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .collect();
    for alternatives in ["anyOf", "oneOf", "allOf"] {
        for alternative in schema
            .get(alternatives)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            found.extend(properties(alternative));
        }
    }
    found
}

/// The top-level key `T` refused as unknown, when another tool takes a key by that
/// name. Any other key is the caller's own text and is never echoed.
fn unknown_tool_key<T: Tool>(error: &DecodeError, input: &Value) -> Option<String> {
    if error.path().is_some() || !error.reason().starts_with("unknown field") {
        return None;
    }
    let own = schema::input::<T>();
    let takes = |schema: &Value, key: &str| {
        schema
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|properties| properties.contains_key(key))
    };
    let catalog = super::catalog(&[]);
    input.as_object()?.keys().find_map(|key| {
        let elsewhere = catalog.iter().any(|tool| takes(&tool.input_schema, key));
        (!takes(&own, key) && elsewhere).then(|| key.clone())
    })
}

/// Start `tool`, a compiled tool or one of `published`, on `input`.
/// `call_key` is the transport's ID for this call, stable across its retries.
#[must_use]
pub fn start(
    tool: &str,
    input: Value,
    call_key: &str,
    published: &[PublishedCommand],
) -> (Step, State) {
    let compiled = super::TOOLS.iter().any(|entry| entry.name == tool);
    let state = State {
        tool: tool.to_owned(),
        input,
        call_key: call_key.to_owned(),
        rounds: Vec::new(),
        pending: None,
        published: (!compiled)
            .then(|| {
                published
                    .iter()
                    .find(|command| command.name == tool)
                    .cloned()
            })
            .flatten(),
    };
    if !compiled && state.published.is_none() {
        let known = super::TOOLS.iter().map(|entry| entry.name);
        let known = known.chain(published.iter().map(|command| command.name.as_str()));
        return unknown(state, known);
    }
    advance(state)
}

/// Resume a call with the answers to the step it last returned, in order.
#[must_use]
pub fn resume(mut state: State, answers: Vec<Result<Value, RpcError>>) -> (Step, State) {
    let Some(kind) = state.pending.take() else {
        return done(
            state,
            Refusal::internal("This call is not waiting for answers"),
        );
    };
    if answers.len() != kind.answers() {
        let wrote = state
            .rounds
            .iter()
            .any(|round| round.kind == Kind::Write && matches!(round.answers.first(), Some(Ok(_))));
        let refusal = Refusal::internal("The answers do not match the step that asked for them");
        return done(
            state,
            Refusal {
                writes: if wrote {
                    Writes::Committed
                } else {
                    refusal.writes
                },
                ..refusal
            },
        );
    }
    state.rounds.push(Round { kind, answers });
    advance(state)
}

fn advance(mut state: State) -> (Step, State) {
    if let Some(command) = &state.published {
        let Some(round) = state.rounds.first() else {
            let (step, kind) = command.step(&state.input, &state.call_key);
            state.pending = Some(kind);
            return (step, state);
        };
        let [answer] = round.answers.as_slice() else {
            return done(state, Refusal::internal("A published command answers once"));
        };
        let result = command.answered(&state.input, answer.clone());
        return (Step::Done { result }, state);
    }
    let tools = super::TOOLS;
    let Some(entry) = tools.iter().find(|entry| entry.name == state.tool) else {
        return unknown(state, tools.iter().map(|entry| entry.name));
    };
    let outcome = (entry.run)(&state.input);
    let call = Call::new(&state.tool, state.input.clone());
    match outcome {
        Ok(value) => (
            Step::Done {
                result: ToolResult::Ok(value),
            },
            state,
        ),
        Err(refusal) => {
            let refusal = finish(*refusal, entry, &call, &state.call_key);
            (
                Step::Done {
                    result: ToolResult::from_refusal(refusal),
                },
                state,
            )
        }
    }
}

fn unknown<'a>(state: State, known: impl Iterator<Item = &'a str> + Clone) -> (Step, State) {
    let refusal = Refusal::not_found("There is no tool by that name")
        .with_did_you_mean(did_you_mean(&state.tool, known.clone()))
        .with_valid(known);
    done(state, refusal)
}

fn done(state: State, refusal: Refusal) -> (Step, State) {
    let call = Call::new(&state.tool, state.input.clone());
    let refusal = match refusal.retry.is_same() && refusal.retries() {
        true => refusal.with_retry(call),
        false => refusal,
    };
    (
        Step::Done {
            result: ToolResult::Refused(Box::new(refusal)),
        },
        state,
    )
}

/// Fill what every refusal carries: a complete retry, and for a bad argument
/// what fits there and an example.
fn finish(mut refusal: Refusal, entry: &Entry, call: &Call, call_key: &str) -> Refusal {
    if refusal.retry.is_same() && refusal.retries() {
        refusal.retry = call.clone();
    }
    let input_schema = (entry.def)().input_schema;
    let keyed = input_schema.pointer("/properties/request_key").is_some();
    if refusal.writes == Writes::Unknown && keyed {
        // The same key lands the write once, so the retry repeats it.
        let given = call
            .input
            .get("request_key")
            .and_then(Value::as_str)
            .and_then(|key| RequestKey::parse(key).ok());
        if let Value::Object(input) = &mut refusal.retry.input {
            input.insert(
                "request_key".into(),
                RequestKey::effective(given, call_key).as_str().into(),
            );
        }
    }
    if refusal.code == RpcErrorCode::InvalidArgument {
        let field = refusal.field.get_or_insert_with(String::new).clone();
        if refusal.expected.is_none() {
            refusal.expected = Some(schema::at(&input_schema, &FieldPath::parse(&field)));
        }
        if refusal.example.is_none() {
            refusal.example = Some((entry.example)());
        }
    }
    refusal
}
