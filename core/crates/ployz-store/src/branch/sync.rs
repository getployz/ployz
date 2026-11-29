//! Sync: compare any two Environments of a Project and bring the ticked rows from one
//! into the other, staged in the receiver's Working State. Nothing is removed,
//! published or deployed. Each row carries a fingerprint of both its values as read,
//! so a row that moved since comes back as a clash while the rest land. A secret's
//! value never travels: it arrives with the value the person syncing types, or Not set.

use uuid::Uuid;

use super::*;
use crate::digest::short_digest;
use crate::variables::{VariableKey, refuse_template, validate_text};
use crate::{SecretValue, Trusted, client_sealed};

/// Compare two Environments of a Project: what a Sync from `from` would stage in `into`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SyncQuery {
    /// The Environment whose settings come in.
    #[serde(default)]
    pub from: EnvironmentRef,
    /// The Environment they land in, in the same Project.
    #[serde(default)]
    pub into: EnvironmentRef,
}

/// The rows a Sync from `from` into `into` can bring in, worded.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SyncView {
    pub from: EnvironmentSummary,
    pub into: EnvironmentSummary,
    /// Each row a Sync can bring in, in row order. Settings each Environment keeps as
    /// its own (sizing, domains, generated addresses, the Git branch, Volume data)
    /// never are, and nothing `into` has that `from` lacks is removed.
    pub rows: Vec<SyncRow>,
}

impl SyncView {
    /// Every ticked row, as [`SyncChanges::rows`] takes them.
    #[must_use]
    pub fn ticked(&self) -> Vec<SyncPick> {
        self.rows
            .iter()
            .filter(|row| row.ticked)
            .map(SyncRow::pick)
            .collect()
    }
}

impl SyncRow {
    /// This row ticked, at the fingerprint it was read at.
    #[must_use]
    pub fn pick(&self) -> SyncPick {
        SyncPick {
            row: self.at.row().clone(),
            fingerprint: self.fingerprint.clone(),
        }
    }
}

/// One row a Sync can bring in.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SyncRow {
    #[serde(flatten)]
    #[ts(flatten)]
    pub at: NamedRow,
    /// New in `into`, or an edit of what it has.
    pub change: SyncChange,
    /// The row in words, such as `web TIMEOUT 30 → 60`.
    pub text: String,
    /// The value that comes in; a secret reads `{"secret": true}`.
    pub from: Value,
    /// The receiver's value now; null when it has none.
    pub into: Value,
    /// Brought in unless someone unticks it.
    pub ticked: bool,
    /// The row of the new node it is in: it lands only with that row.
    pub requires: Option<RowId>,
    /// A secret: only its name comes in. Give [`SyncChanges::values`] a value for
    /// it, or it arrives Not set and the receiver's deploys leave it out.
    pub secret: bool,
    /// Both values as read: pass it back in [`SyncPick::fingerprint`].
    pub fingerprint: String,
}

/// What a row does in the receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SyncChange {
    /// It brings what the receiver lacks.
    New,
    /// It replaces the receiver's value.
    Edited,
}

/// Bring the ticked rows of a Compare from one Environment into another, staged in
/// the receiver's Working State. Each lands only while both its values are as read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SyncChanges {
    /// As [`SyncQuery::from`].
    #[serde(default)]
    pub from: EnvironmentRef,
    /// As [`SyncQuery::into`].
    #[serde(default)]
    pub into: EnvironmentRef,
    /// The ticked rows, each with the fingerprint it was read at.
    pub rows: Vec<SyncPick>,
    /// A value for each ticked secret, by RowId or by name: plain text sealed at
    /// once, never shown back, or a value the browser sealed for the receiver.
    #[serde(default)]
    #[ts(as = "Option<BTreeMap<RowRef, SecretValue>>", optional)]
    pub values: BTreeMap<RowRef, SecretValue>,
}

/// A ticked row, as a Compare showed it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SyncPick {
    pub row: RowId,
    /// [`SyncRow::fingerprint`] as read.
    pub fingerprint: String,
}

/// What a Sync staged, and the rows that moved since they were read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Synced {
    pub from: EnvironmentSummary,
    pub into: EnvironmentSummary,
    /// The rows that landed, as they were brought in.
    pub landed: Vec<SyncRow>,
    /// The rows that changed on either side since they were read: none of them landed.
    pub clashed: Vec<SyncClash>,
    /// Nodes staged in `into`'s Working State.
    pub staged: Vec<NodeName>,
}

/// A ticked row that didn't land because a side changed since it was read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SyncClash {
    pub row: RowId,
    /// The row as it is now, with its fresh fingerprint; none when nothing is left to
    /// bring in, as when the receiver holds the same value now.
    pub now: Option<SyncRow>,
}

/// The two Environments of a Sync, checked to be two of one Project.
fn target(
    tx: &mut dyn Tx,
    who: &Actor,
    (from, into): (&EnvironmentRef, &EnvironmentRef),
) -> Result<(EnvironmentId, EnvironmentId), RpcError> {
    let from = scope::environment(tx, who, from)?.summary;
    let into = scope::environment(tx, who, into)?.summary;
    let next = FollowUp::EnvironmentSync {
        place: Place::of(&into),
    }
    .details();
    if into.project != from.project {
        return Err(error::invalid(
            format!(
                "Sync stays within a Project: {} is in {}, {} in {}",
                from.name, from.project, into.name, into.project
            ),
            next,
        ));
    }
    if into.id == from.id {
        return Err(error::invalid(
            format!("{} can't sync from itself", into.name),
            next,
        ));
    }
    Ok((from.id, into.id))
}

/// The rows of `plan` a Sync can bring in, worded.
fn compare(from: &Environment, into: &Environment, plan: &Plan) -> Result<Vec<SyncRow>, RpcError> {
    let (from_names, into_names) = (from.names(), into.names());
    let sides = [&from.working, &into.working];
    plan.rows()
        .iter()
        .filter(|row| matches!(row.verdict, Verdict::Moves(_)))
        .map(|row| {
            let at = named(&sides, &row.id).ok_or_else(|| error::corrupt("Sync row"))?;
            let change = match row.into {
                Cell::Absent => SyncChange::New,
                Cell::Value(_) | Cell::Secret { .. } | Cell::SecretWithoutValue => {
                    SyncChange::Edited
                }
            };
            let secret = row.from.is_secret() || row.into.is_secret();
            let from_value = shown(&from.working, &from_names, &row.id, &row.from);
            let into_value = shown(&into.working, &into_names, &row.id, &row.into);
            let fingerprint = short_digest(
                &serde_json::to_string(&[&row.from, &row.into]).expect("cells are JSON"),
            );
            Ok(SyncRow {
                text: words(&at, change, secret, (&from_value, &into_value)),
                change,
                from: from_value,
                into: into_value,
                ticked: true,
                requires: row.requires.clone(),
                secret,
                fingerprint,
                at,
            })
        })
        .collect()
}

/// A row in words: `web TIMEOUT 30 → 60`, `web TIMEOUT 60` for a new one, `Service
/// worker` for a new node, and a secret by name only.
fn words(
    at: &NamedRow,
    change: SyncChange,
    secret: bool,
    (from, into): (&Value, &Value),
) -> String {
    let Some(name) = at.name() else {
        let kind = match at.kind {
            EnvironmentNodeType::Service => "Service",
            EnvironmentNodeType::Volume => "Volume",
            EnvironmentNodeType::Config => "Config",
        };
        return format!("{kind} {}", at.node());
    };
    let name = name.strip_prefix("env.").unwrap_or(name);
    let place = format!("{} {name}", at.node());
    match (secret, change) {
        (true, _) => format!("{place}: secret, value not shown"),
        (false, SyncChange::New) => format!("{place} {}", value_words(from)),
        (false, SyncChange::Edited) => {
            format!("{place} {} → {}", value_words(into), value_words(from))
        }
    }
}

/// A shown value in a row's words: text as it is, anything else as compact JSON, cut
/// to a line.
fn value_words(value: &Value) -> String {
    const LONGEST: usize = 60;
    let text = match value {
        Value::Null => "unset".to_owned(),
        Value::String(text) => text.clone(),
        // A source by what it runs: its image, or its repository.
        Value::Object(source) => match (source.get("image"), source.get("repository")) {
            (Some(Value::String(image)), _) => image.clone(),
            (_, Some(Value::String(repository))) => repository.clone(),
            _ => value.to_string(),
        },
        Value::Bool(_) | Value::Number(_) | Value::Array(_) => value.to_string(),
    };
    let line = text.lines().next().unwrap_or_default();
    match line.chars().count() > LONGEST || line.len() < text.len() {
        true => format!("{}…", line.chars().take(LONGEST).collect::<String>()),
        false => line.to_owned(),
    }
}

pub(crate) fn sync_view(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &SyncQuery,
) -> Result<SyncView, RpcError> {
    let target = target(tx, who, (&query.from, &query.into))?;
    let (from, into) = scope::load_pair(tx, who, (&target.0, &target.1))?;
    let plan = Move::sync(tx, &from, &into)?.plan(&into.working);
    Ok(SyncView {
        rows: compare(&from, &into, &plan)?,
        from: from.summary,
        into: into.summary,
    })
}

/// How many rows a Sync of `from` into `into` brings in.
pub(crate) fn changes_into(
    tx: &mut dyn Tx,
    from: &Environment,
    into: &Environment,
) -> Result<usize, RpcError> {
    let plan = Move::sync(tx, from, into)?.plan(&into.working);
    Ok(plan
        .rows()
        .iter()
        .filter(|row| matches!(row.verdict, Verdict::Moves(_)))
        .count())
}

pub(crate) fn sync(
    tx: &mut dyn Tx,
    who: &Actor,
    request: &SyncChanges,
    trusted: &Trusted,
) -> Result<Synced, RpcError> {
    if request.rows.is_empty() {
        return Err(error::invalid("Tick at least one row to sync", json!({})));
    }
    let target = target(tx, who, (&request.from, &request.into))?;
    let (from, mut into) = scope::lock_pair(tx, who, (&target.0, &target.1))?;
    // A shut-down PR Environment (its removal applied, no mark) keeps every row: it syncs.
    crate::removal::marked(tx, &from)?;
    crate::removal::marked(tx, &into)?;
    let asks = review::move_asks(tx, &into, trusted)?;
    let way = Move::sync(tx, &from, &into)?;
    let plan = way.plan(&into.working);
    let rows = compare(&from, &into, &plan)?;
    let now = |row: &RowId| rows.iter().find(|now| now.at.row() == row);
    let asked: BTreeSet<&RowId> = request.rows.iter().map(|pick| &pick.row).collect();
    // A row whose new node isn't ticked can't land without it.
    if let Some(orphan) = request.rows.iter().find(|pick| {
        now(&pick.row)
            .and_then(|row| row.requires.as_ref())
            .is_some_and(|node| !asked.contains(node))
    }) {
        let label =
            now(&orphan.row).map_or_else(|| orphan.row.to_string(), |row| row.at.to_string());
        return Err(error::invalid(
            format!("{label} is part of a new node: tick the node too"),
            json!({ "row": orphan.row }),
        ));
    }
    let moved: BTreeSet<&RowId> = request
        .rows
        .iter()
        .filter(|pick| now(&pick.row).is_none_or(|row| row.fingerprint != pick.fingerprint))
        .map(|pick| &pick.row)
        .collect();
    // A new node that moved takes its rows with it.
    let (landing, clashed): (Vec<&SyncPick>, Vec<&SyncPick>) =
        request.rows.iter().partition(|pick| {
            !moved.contains(&pick.row)
                && !now(&pick.row)
                    .and_then(|row| row.requires.as_ref())
                    .is_some_and(|node| moved.contains(node))
        });
    let picks: BTreeSet<RowId> = landing.iter().map(|pick| pick.row.clone()).collect();
    let values = values(&rows, &into, &picks, request)?;
    let values = sealed(&rows, &into, trusted.sealer(who), &values)?;
    let staged = match picks.is_empty() {
        true => Vec::new(),
        false => way.apply(tx, who, &mut into, (&plan, &picks, &values), trusted)?,
    };
    let fingerprints: BTreeMap<&RowId, &String> = values
        .iter()
        .filter_map(|(row, cell)| match cell {
            SealedCell::Secret(sealed) => Some((row, &sealed.fingerprint)),
            SealedCell::Cell(_) => None,
        })
        .collect();
    let asked = json!({ "rows": request.rows, "values": fingerprints });
    review::approve_move(
        tx,
        who,
        &into,
        asks,
        review::Moving::Sync(&from.summary, &asked),
    )?;
    Ok(Synced {
        landed: rows
            .iter()
            .filter(|row| picks.contains(row.at.row()))
            .cloned()
            .collect(),
        clashed: clashed
            .iter()
            .map(|pick| SyncClash {
                row: pick.row.clone(),
                now: now(&pick.row).cloned(),
            })
            .collect(),
        from: from.summary,
        into: into.summary,
        staged,
    })
}

/// `request`'s values, each for the landing secret row it names among `rows`.
fn values(
    rows: &[SyncRow],
    into: &Environment,
    picks: &BTreeSet<RowId>,
    request: &SyncChanges,
) -> Result<BTreeMap<RowId, SecretValue>, RpcError> {
    let named = names(rows, into);
    let mut values = BTreeMap::new();
    for (asked, value) in &request.values {
        let row = resolve_one(asked, &named)?;
        if !request.rows.iter().any(|pick| pick.row == row) {
            return Err(error::invalid(
                format!("{}: tick the row to give it a value", label(rows, &row)),
                json!({ "row": row }),
            ));
        }
        // A value for a row that clashed waits for the retry that brings it in.
        if picks.contains(&row) {
            values.insert(row, value.clone());
        }
    }
    Ok(values)
}

/// Where each of `rows` lands in a Sync of `from` into `into`: the receiver's own
/// Service, by ID, and the variable, resolved as the Sync resolves them. Returns the
/// receiver with the targets.
pub(crate) fn sealing_targets(
    tx: &mut dyn Tx,
    who: &Actor,
    side: (&EnvironmentRef, &EnvironmentRef),
    rows: &[RowRef],
) -> Result<
    (
        EnvironmentSummary,
        Vec<crate::sealing_targets::SyncSealingTarget>,
    ),
    RpcError,
> {
    let target = target(tx, who, side)?;
    let (from, into) = scope::load_pair(tx, who, (&target.0, &target.1))?;
    let plan = Move::sync(tx, &from, &into)?.plan(&into.working);
    let compared = compare(&from, &into, &plan)?;
    let named = names(&compared, &into);
    let values = rows
        .iter()
        .map(|asked| {
            let row = resolve_one(asked, &named)?;
            let label = label(&compared, &row);
            let refuse = |message: &str| {
                error::invalid(format!("{label}: {message}"), json!({ "row": row }))
            };
            let At::Variable(key) = row.at().clone() else {
                return Err(refuse("it isn't a secret"));
            };
            let service = receiving(&into, &row).ok_or_else(|| {
                error::invalid(
                    format!("{label}: {NOT_THERE}"),
                    FollowUp::SyncThenSetSecret {
                        label: label.clone(),
                        place: Place::of(&into.summary),
                    }
                    .within(json!({ "row": row })),
                )
            })?;
            let service = Uuid::parse_str(&service.id)
                .map_err(|_| refuse(crate::sealing_targets::UNBOUND))?;
            Ok(crate::sealing_targets::SyncSealingTarget {
                asked: asked.clone(),
                row,
                service,
                key,
                label,
            })
        })
        .collect::<Result<_, RpcError>>()?;
    Ok((into.summary, values))
}

/// Every name `rows` go by: as the sender calls them, and as the receiver does.
fn names(rows: &[SyncRow], into: &Environment) -> Vec<NamedRow> {
    rows.iter()
        .flat_map(|row| [Some(row.at.clone()), named(&[&into.working], row.at.row())])
        .flatten()
        .collect()
}

/// `row` as reads show it, else its RowId.
fn label(rows: &[SyncRow], row: &RowId) -> String {
    rows.iter()
        .find(|shown| shown.at.row() == row)
        .map_or_else(|| row.to_string(), |shown| shown.at.to_string())
}

/// The receiver's own Service that secret `row` lands in: what a client-sealed value
/// binds to, so it must be there already.
fn receiving<'receiver>(
    receiver: &'receiver Environment,
    row: &RowId,
) -> Option<&'receiver SavedServiceIntent> {
    receiver
        .working
        .services
        .iter()
        .find(|service| service.lineage_id == row.lineage())
}

/// Why a client-sealed value for a row can't land: its Service isn't in the receiver.
const NOT_THERE: &str = "its Service isn't there yet, so nothing can be sealed for it";

/// `values` sealed, each for a landing secret of `into`. Plain text is refused,
/// through `sealer` for the CLI.
fn sealed(
    rows: &[SyncRow],
    into: &Environment,
    sealer: client_sealed::Sealer<'_>,
    values: &BTreeMap<RowId, SecretValue>,
) -> Result<BTreeMap<RowId, SealedCell>, RpcError> {
    values
        .iter()
        .map(|(row, value)| {
            let label = label(rows, row);
            let secret = rows
                .iter()
                .any(|shown| shown.at.row() == row && shown.secret);
            if !secret {
                return Err(error::invalid(
                    format!("{label}: only a secret row takes a value"),
                    json!({ "row": row }),
                ));
            }
            let sealed = seal_secret(row, &label, value, into, sealer)?;
            Ok((row.clone(), SealedCell::Secret(sealed)))
        })
        .collect()
}

/// `value` for secret `row` (labelled `label`) of `receiver`, once it is one the row
/// takes. Plain text is refused, through `sealer` for the CLI. A client-sealed value
/// binds to the receiver's own Service, so it needs that Service there already.
fn seal_secret(
    row: &RowId,
    label: &str,
    value: &SecretValue,
    receiver: &Environment,
    sealer: client_sealed::Sealer<'_>,
) -> Result<SealedSecret, RpcError> {
    let At::Variable(key) = row.at() else {
        return Err(error::invalid(
            format!("{label} isn't a secret"),
            json!({ "row": row }),
        ));
    };
    let key = VariableKey::parse(key)?;
    let refused =
        |message: &str| error::invalid(format!("{label}: {message}"), json!({ "row": row }));
    match value {
        SecretValue::Text(_) => {
            Err(sealer.refuse(key.as_str(), refused(client_sealed::PLAINTEXT_REFUSED)))
        }
        SecretValue::ClientSealed(value) => {
            let service = receiving(receiver, row).ok_or_else(|| refused(NOT_THERE))?;
            let receiver = client_sealed::Receiver {
                environment: &receiver.summary.id,
                service,
            };
            client_sealed::accept(value.clone(), &key, &receiver, refused)
        }
    }
}

/// Refuse plain text `value` for secret `key` at `row` (labelled `label`), as a
/// Sync refuses it before sealing. A CLI that seals the text itself runs this first.
pub(crate) fn admit_secret_text(
    row: &RowId,
    label: &str,
    key: &VariableKey,
    value: &str,
) -> Result<(), RpcError> {
    if value.is_empty() {
        return Err(error::invalid(
            format!("{label}: a secret needs a value"),
            json!({ "row": row }),
        ));
    }
    validate_text(key, value)?;
    refuse_template(key, value)
}
