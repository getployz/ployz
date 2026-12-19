//! What a tool answers: a value, or a refusal that says what to call instead.
//! Store errors are mapped here, so no CLI text or echoed value reaches an agent.

use ployz_core::RpcErrorCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use super::ToolId;
use super::step::Fix;

/// A tool's answer: a value, a call [`Held`] on a person, or a [`Refusal`] that says
/// what to call instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(into = "Wire", try_from = "Wire")]
#[ts(type = "{ ok: true, value: JsonValue } | { ok: false, refusal: Refusal, held?: HeldOn }")]
pub enum ToolResult {
    Ok(Value),
    Held(Box<Held>),
    Refused(Box<Refusal>),
}

impl ToolResult {
    pub(crate) fn from_refusal(refusal: Refusal) -> Self {
        match refusal.held_on() {
            Some(on) => Self::Held(Box::new(Held {
                on,
                fallback: refusal.with_retry(Call::same()),
            })),
            None => Self::Refused(Box::new(refusal)),
        }
    }

    #[must_use]
    pub fn held_at(proposal_id: &str, url: &str, reread: Reread) -> Self {
        let unapproved = RpcErrorCode::from(ployz_core::APPROVAL_REQUIRED_CODE);
        let (message, status) = match reread {
            Reread::Waiting => (
                format!("Waiting for approval at {url}. Nothing ran yet."),
                Some("presented"),
            ),
            Reread::Unread => (
                format!(
                    "Couldn't read whether it was approved; see {url}. Nothing ran from this call."
                ),
                None,
            ),
        };
        let refusal = Refusal::new(unapproved, message)
            .with_detail("proposal_id", proposal_id.into())
            .with_detail("url", url.into());
        Self::from_refusal(match status {
            Some(status) => refusal.with_detail("status", status.into()),
            None => refusal,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reread {
    Waiting,
    Unread,
}

/// Where a held call's Proposal stands, as Cloud read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Presented,
    Approved,
    Denied { reason: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub on: HeldOn,
    pub fallback: Refusal,
}

/// What a held call waits on, and where a person acts on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum HeldOn {
    /// A Proposal a person approves or denies at `url`.
    Proposal { proposal_id: String, url: String },
    /// An unclaimed Organization a person claims at `url`.
    Claim { url: String },
}

#[derive(Serialize, Deserialize)]
struct Wire {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refusal: Option<Box<Refusal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<HeldOn>,
}

impl From<ToolResult> for Wire {
    fn from(result: ToolResult) -> Self {
        match result {
            ToolResult::Ok(value) => Self {
                ok: true,
                value: Some(value),
                refusal: None,
                held: None,
            },
            ToolResult::Held(held) => Self {
                ok: false,
                value: None,
                refusal: Some(Box::new(held.fallback)),
                held: Some(held.on),
            },
            ToolResult::Refused(refusal) => Self {
                ok: false,
                value: None,
                refusal: Some(refusal),
                held: None,
            },
        }
    }
}

impl TryFrom<Wire> for ToolResult {
    type Error = &'static str;

    fn try_from(wire: Wire) -> Result<Self, &'static str> {
        match (wire.ok, wire.value, wire.refusal, wire.held) {
            (true, Some(value), None, None) => Ok(Self::Ok(value)),
            (false, None, Some(refusal), Some(on)) => Ok(Self::Held(Box::new(Held {
                on,
                fallback: *refusal,
            }))),
            (false, None, Some(refusal), None) => Ok(Self::Refused(refusal)),
            _ => Err("a result holds a value when ok and a refusal otherwise"),
        }
    }
}

/// A tool and its input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Call {
    pub tool: String,
    pub input: Value,
}

impl Call {
    #[must_use]
    pub fn new(tool: &str, input: Value) -> Self {
        Self {
            tool: tool.to_owned(),
            input,
        }
    }

    #[must_use]
    pub fn to(tool: ToolId, input: Value) -> Self {
        Self::new(tool.name(), input)
    }

    fn same() -> Self {
        Self::new("", json!({}))
    }

    pub(crate) const fn is_same(&self) -> bool {
        self.tool.is_empty()
    }

    /// Whether a refusal leaves this retry out: none was set, or its input holds a
    /// secret's text, which no refusal hands back (#3346), whatever it refused.
    fn withheld(&self) -> bool {
        self.is_same() || holds_secret_text(&self.input)
    }
}

/// Whether a refused call wrote anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Writes {
    None,
    Committed,
    Unknown,
}

/// Why a call did not answer, and what to call instead. The message names
/// things but never echoes a value the caller sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Refusal {
    pub code: RpcErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_you_mean: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub valid: Vec<String>,
    #[serde(default = "Call::same", skip_serializing_if = "Call::withheld")]
    #[ts(as = "Option<Call>", optional)]
    pub retry: Call,
    pub writes: Writes,
    #[serde(default)]
    pub next: Vec<Call>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
    /// The call sent text the Store keeps sealed, so no retry repeats it. Text under
    /// `secret` never reaches a retry anyway; see [`Call::withheld`].
    #[serde(skip)]
    #[ts(skip)]
    pub secret_sent: bool,
}

impl Refusal {
    pub(crate) fn new(code: RpcErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            field: None,
            expected: None,
            example: None,
            did_you_mean: None,
            valid: Vec::new(),
            retry: Call::same(),
            writes: Writes::None,
            next: Vec::new(),
            details: Value::Null,
            secret_sent: false,
        }
    }

    /// `invalid_argument` at `field`; the machine adds what fits there.
    pub(crate) fn invalid(message: impl Into<String>, field: &str) -> Self {
        Self {
            field: Some(field.to_owned()),
            ..Self::new(RpcErrorCode::InvalidArgument, message)
        }
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(RpcErrorCode::NotFound, message)
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(RpcErrorCode::Internal, message)
    }

    pub(crate) fn with_valid<'a>(mut self, valid: impl IntoIterator<Item = &'a str>) -> Self {
        self.valid = valid.into_iter().map(str::to_owned).collect();
        self
    }

    pub(crate) fn with_did_you_mean(mut self, closest: Option<&str>) -> Self {
        self.did_you_mean = closest.map(str::to_owned);
        self
    }

    pub(crate) fn with_retry(mut self, retry: Call) -> Self {
        self.retry = retry;
        self
    }

    pub(crate) fn with_detail(mut self, key: &str, value: Value) -> Self {
        let mut details = match self.details {
            Value::Object(details) => details,
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => Map::new(),
        };
        details.insert(key.into(), value);
        self.details = details.into();
        self
    }

    pub(crate) fn retries(&self) -> bool {
        !self.secret_sent
            && self.held_on().is_none()
            && self.details.get("proposal_id").is_none()
            && self.code != RpcErrorCode::Ambiguous
            && self.details.get("settled") != Some(&Value::Bool(true))
    }

    fn held_on(&self) -> Option<HeldOn> {
        if let Some(Fix::Claim { url }) = self.fix() {
            return Some(HeldOn::Claim { url });
        }
        let named = |key| self.details.get(key).and_then(Value::as_str);
        if named("status").is_some_and(|status| status != "presented") {
            return None;
        }
        Some(HeldOn::Proposal {
            proposal_id: named("proposal_id")?.to_owned(),
            url: named("url")?.to_owned(),
        })
    }

    /// The structured fix, if a human must act.
    #[must_use]
    pub fn fix(&self) -> Option<Fix> {
        self.details
            .get("fix")
            .and_then(|fix| serde_json::from_value(fix.clone()).ok())
    }
}

/// Whether `value` holds a secret's plain text: text anywhere under a `secret`
/// field, whatever its other fields and however deep.
fn holds_secret_text(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(field, value)| {
            (field == "secret" && holds_text(value)) || holds_secret_text(value)
        }),
        Value::Array(items) => items.iter().any(holds_secret_text),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn holds_text(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Object(fields) => fields.values().any(holds_text),
        Value::Array(items) => items.iter().any(holds_text),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// The closest of `options` to a mistyped `input`, if any is close: same letters
/// ignoring case and `-`/`_`, or a small edit distance. Never applied, only suggested.
pub(crate) fn did_you_mean<'a>(
    input: &str,
    options: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let squash = |text: &str| {
        text.chars()
            .filter(|c| !matches!(c, '-' | '_'))
            .flat_map(char::to_lowercase)
            .collect::<Vec<_>>()
    };
    let input = squash(input);
    options
        .into_iter()
        .map(|option| (distance(&input, &squash(option)), option))
        .filter(|(distance, _)| *distance <= (input.len() / 3).max(2))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, option)| option)
}

fn distance(a: &[char], b: &[char]) -> usize {
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    for (i, x) in a.iter().enumerate() {
        let mut current = vec![i + 1];
        for ((y, above_left), above) in b.iter().zip(&previous).zip(previous.iter().skip(1)) {
            let left = current.last().copied().unwrap_or_default();
            current.push(
                (above_left + usize::from(x != y))
                    .min(above + 1)
                    .min(left + 1),
            );
        }
        previous = current;
    }
    previous.last().copied().unwrap_or_default()
}
