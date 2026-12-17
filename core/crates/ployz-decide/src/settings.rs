//! Cluster settings kept as signed changes. Each change names every change of its subject
//! its author held, a replica keeps every change it admits, and it reads a subject from
//! the changes no held change names.

use std::collections::BTreeSet;

/// One signed change as these rules see it.
pub trait Change {
    type Id: Ord + Clone;
    type Value: Eq;
    /// The changes this one replaces.
    fn after(&self) -> &BTreeSet<Self::Id>;
    /// One more than the highest change in `after`.
    fn generation(&self) -> u64;
    fn value(&self) -> &Self::Value;
    fn same_subject(&self, other: &Self) -> bool;
    /// It only narrows, so an author that has left may still supply it.
    fn clears(&self) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Accept,
    /// A replaced change is not held yet. A later offer brings it again.
    Wait,
    Refuse,
}

/// The heads disagree. Only a write that names all of them settles it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Conflict;

/// The held changes `wanted` picks that no held change replaces.
pub fn heads<'a, C: Change + 'a>(
    held: impl IntoIterator<Item = (&'a C::Id, &'a C)> + Clone,
    wanted: impl Fn(&C) -> bool,
) -> Vec<(&'a C::Id, &'a C)> {
    let replaced: BTreeSet<&C::Id> = held
        .clone()
        .into_iter()
        .flat_map(|(_, change)| change.after())
        .collect();
    held.into_iter()
        .filter(|(id, change)| wanted(change) && !replaced.contains(id))
        .collect()
}

/// The one value every head holds, `None` with no head.
///
/// # Errors
/// [`Conflict`] when two heads hold different values.
pub fn settled<'a, C: Change>(heads: &[(&C::Id, &'a C)]) -> Result<Option<&'a C::Value>, Conflict> {
    counted(heads, |_, _| true)
}

/// [`settled`] over heads that must all count. A head that no longer counts fails closed
/// until a write names it, so neither it nor what it replaced is read.
///
/// # Errors
/// [`Conflict`] when a head does not count or two heads hold different values.
pub fn counted<'a, C: Change>(
    heads: &[(&C::Id, &'a C)],
    counts: impl Fn(&C::Id, &C) -> bool,
) -> Result<Option<&'a C::Value>, Conflict> {
    if heads.iter().any(|(id, change)| !counts(id, change)) {
        return Err(Conflict);
    }
    let mut values = heads.iter().map(|(_, change)| change.value());
    let first = values.next();
    if values.any(|value| Some(value) != first) {
        return Err(Conflict);
    }
    Ok(first)
}

/// Every change the roots name, directly or through changes `known` holds, and the roots.
pub fn vouched<'a, C: Change + 'a>(
    roots: impl IntoIterator<Item = &'a C::Id>,
    known: impl Fn(&C::Id) -> Option<&'a C>,
) -> BTreeSet<C::Id> {
    let mut found = BTreeSet::new();
    let mut next: Vec<&C::Id> = roots.into_iter().collect();
    while let Some(id) = next.pop() {
        if found.insert(id.clone())
            && let Some(change) = known(id)
        {
            next.extend(change.after());
        }
    }
    found
}

/// Whether a replica takes a change it does not hold yet. `active` is whether the roster
/// the offer leaves counts the author, or an accepted change that counts names this one
/// through [`vouched`], `departed` whether a held withdrawal names the
/// author's exact binding, and `priors` the replica's copy of each change in `after`.
pub fn admit<'a, C: Change + 'a>(
    item: &C,
    active: bool,
    departed: impl FnOnce() -> bool,
    priors: impl IntoIterator<Item = Option<&'a C>>,
) -> Admission {
    if !active && !(item.clears() && departed()) {
        return Admission::Refuse;
    }
    let mut missing = false;
    let mut generation = 0;
    for prior in priors {
        match prior {
            None => missing = true,
            Some(prior) if !prior.same_subject(item) => return Admission::Refuse,
            Some(prior) => generation = generation.max(prior.generation()),
        }
    }
    if missing {
        Admission::Wait
    } else if generation.checked_add(1) == Some(item.generation()) {
        Admission::Accept
    } else {
        Admission::Refuse
    }
}

/// The generation and `after` of a write of `value` over `heads`, or `None` when the one
/// head already holds it and the write would change nothing.
pub fn next<C: Change>(heads: &[(&C::Id, &C)], value: &C::Value) -> Option<(u64, BTreeSet<C::Id>)> {
    next_counted(heads, value, |_, _| true)
}

/// [`next`] that restates `value` over a head that no longer counts.
pub fn next_counted<C: Change>(
    heads: &[(&C::Id, &C)],
    value: &C::Value,
    counts: impl Fn(&C::Id, &C) -> bool,
) -> Option<(u64, BTreeSet<C::Id>)> {
    if let [(id, only)] = heads
        && only.value() == value
        && counts(id, only)
    {
        return None;
    }
    let generation = heads
        .iter()
        .map(|(_, change)| change.generation())
        .max()
        .unwrap_or(0)
        + 1;
    Some((
        generation,
        heads.iter().map(|(id, _)| (*id).clone()).collect(),
    ))
}
