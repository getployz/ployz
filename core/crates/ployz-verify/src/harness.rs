//! The test harness every model shares: the whole state space, the first path that breaks a
//! property or reaches a `sometimes`, and a schedule followed step by step.
//!
//! A model keeps its `story`, its start states and its assertions on a path. The checker's
//! own discovery is not the first path in BFS order, since `check_block` stores every
//! violation it visits, each overwriting the last, and `finish_when` is read once per
//! 1500-state block. So `first_break` walks the states itself in the checker's BFS order, on
//! one thread so the path is the same from run to run.

use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    fmt::Debug,
    hash::{DefaultHasher, Hash, Hasher},
};

use stateright::{Checker, Expectation, HasDiscoveries, Model, Property};

pub(crate) type Path<M> = Vec<(<M as Model>::State, Option<<M as Model>::Action>)>;

/// The code as it ships, or one change proposed to it that `F` names. A model checks both
/// to show what the proposal fixes, and a `Broken` flag replays only a bug the shipped code
/// had.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) enum Variant<F> {
    #[default]
    Shipped,
    Proposed(F),
}

impl<F: Copy> Variant<F> {
    pub(crate) const fn is_shipped(self) -> bool {
        matches!(self, Self::Shipped)
    }

    pub(crate) const fn is_proposed(self) -> bool {
        matches!(self, Self::Proposed(_))
    }

    /// The proposal, or `None` on the shipped code.
    pub(crate) const fn proposal(self) -> Option<F> {
        match self {
            Self::Shipped => None,
            Self::Proposed(proposal) => Some(proposal),
        }
    }
}

/// The `omit` of a model whose rows take nothing out to show they are reached no other way.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Never {}

/// One `sometimes`: a branch the code handles, read from the state that took it.
///
/// A row is a property of the models whose `on` holds. `omit` is what to take out of such a
/// model, as the model's `O` says, to show no other path reaches the row's `reached`.
pub(crate) struct Coverage<M: Model, O: 'static = Never> {
    pub(crate) name: &'static str,
    pub(crate) on: fn(&M) -> bool,
    pub(crate) omit: Option<O>,
    pub(crate) reached: fn(&M, &M::State) -> bool,
}

/// A row that is reached on every model.
pub(crate) fn everywhere<M>(_: &M) -> bool {
    true
}

/// The rows of `rows` that `model` reaches, as properties.
pub(crate) fn sometimes<'a, M: Model, O>(
    rows: &'a [Coverage<M, O>],
    model: &'a M,
) -> impl Iterator<Item = Property<M>> + 'a {
    rows.iter()
        .filter(|row| (row.on)(model))
        .map(|row| Property::sometimes(row.name, row.reached))
}

/// Every row that `model` reaches has a discovery in `checker`.
pub(crate) fn assert_reached<M: Model, O>(
    rows: &[Coverage<M, O>],
    model: &M,
    checker: &impl Checker<M>,
) where
    M::State: Hash + Clone + PartialEq,
    M::Action: Clone + PartialEq,
{
    for row in rows.iter().filter(|row| (row.on)(model)) {
        assert!(
            checker.discovery(row.name).is_some(),
            "{} is never reached",
            row.name
        );
    }
}

/// Each row that `model` reaches stays unreached once its `omit` is taken out of `model`
/// by `omitting`, so no other path satisfies its predicate. A row that stays reached is
/// vacuous: its predicate is looser than its name. It returns one line per cut, with the
/// number of states the cut model explored.
pub(crate) fn assert_omissions<M, O>(
    rows: &[Coverage<M, O>],
    model: &M,
    omitting: impl Fn(&M, O) -> M,
) -> Vec<String>
where
    M: Model + Clone + Send + Sync + 'static,
    M::State: Hash + Send + Sync + Clone + PartialEq + 'static,
    M::Action: Clone + PartialEq,
    O: Copy + Debug,
{
    let whole = check(model.clone());
    let mut cuts = Vec::new();
    for row in rows.iter().filter(|row| (row.on)(model)) {
        assert!(
            whole.discovery(row.name).is_some(),
            "{} is never reached",
            row.name
        );
        let Some(omit) = row.omit else { continue };
        let cut = check(omitting(model, omit));
        assert!(
            cut.discovery(row.name).is_none(),
            "{} is reached without {omit:?}",
            row.name
        );
        cuts.push(format!(
            "without {omit:?}: {} states, unreached: {}",
            cut.unique_state_count(),
            row.name
        ));
    }
    cuts
}

/// A model that can print a path as a story under the test that found it.
pub(crate) trait Narrated:
    Model<
        State: Clone + Debug + Hash + PartialEq + Send + Sync + 'static,
        Action: Clone + Debug + PartialEq + Send + Sync + 'static,
    > + Clone
    + Debug
    + Send
    + Sync
    + 'static
{
    fn story(&self, path: &[(Self::State, Option<Self::Action>)]) -> String;
}

/// Every state of `model`. The default, `HasDiscoveries::All`, stops once every property has
/// a discovery, at a state count that varies with the threads; an empty `AnyOf` never
/// matches, so the count is the same from run to run.
pub(crate) fn check<M>(model: M) -> impl Checker<M>
where
    M: Model + Send + Sync + 'static,
    M::State: Hash + Send + Sync + Clone + PartialEq + 'static,
    M::Action: Clone + PartialEq,
{
    model
        .checker()
        .threads(4)
        .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
        .spawn_bfs()
        .join()
}

/// Explores until every property in `properties` has a discovery, on four threads. The
/// checker's own discovery for a property is any path that breaks it, not the first.
pub(crate) fn discoveries<M>(model: M, properties: &[&'static str]) -> impl Checker<M> + use<M>
where
    M: Model + Send + Sync + 'static,
    M::State: Hash + Send + Sync + Clone + PartialEq + 'static,
    M::Action: Clone + PartialEq,
{
    model
        .checker()
        .threads(4)
        .finish_when(HasDiscoveries::AllOf(properties.iter().copied().collect()))
        .spawn_bfs()
        .join()
}

/// The first path in BFS order whose last state breaks `property` under `model`, so no
/// shorter path breaks it, printed as a story under the test's name. For a `sometimes`, such
/// as a `COVERAGE` row's name, it is the first path that reaches it. It panics when no path
/// does, as for an `always` that holds.
pub(crate) fn breaks<M: Narrated>(model: M, property: &'static str) -> Path<M> {
    first_break(model, property, |_| true, true).expect("a path breaks the property")
}

/// As `breaks`, the first such path that also satisfies `and`. It explores the whole model,
/// since the first discovery may not pass `and`. The checker keeps one path to each state, so
/// `and` sees only the first path to the state it ends in.
pub(crate) fn breaks_where<M: Narrated>(
    model: M,
    property: &'static str,
    and: impl Fn(&Path<M>) -> bool,
) -> Path<M> {
    first_break(model, property, and, false).expect("a path breaks the property")
}

/// As `breaks_where`, or `None` when no path breaks `property` and satisfies `and`.
///
/// It explores every state when `stop_at_discovery` is false, and asserts the walk
/// generated more than one state before it answers `None`, so a model that cannot leave its
/// start state never passes an absence by exploring nothing.
pub(crate) fn first_break<M: Narrated>(
    model: M,
    property: &'static str,
    and: impl Fn(&Path<M>) -> bool,
    stop_at_discovery: bool,
) -> Option<Path<M>> {
    let named = model
        .properties()
        .into_iter()
        .find(|candidate| candidate.name == property)
        .expect("a model property");
    let reached = matches!(named.expectation, Expectation::Sometimes);
    first_path(
        model,
        property,
        named.condition,
        reached,
        and,
        stop_at_discovery.then_some(property),
    )
}

/// The first path in BFS order to a state where `holds` is `reached` and that satisfies
/// `and`, printed as a story under the test's name, or `None`. With `stop_at` it stops at
/// the first such path; without it, it explores every state.
pub(crate) fn first_path<M: Narrated>(
    model: M,
    what: &str,
    holds: fn(&M, &M::State) -> bool,
    reached: bool,
    and: impl Fn(&Path<M>) -> bool,
    stop_at: Option<&'static str>,
) -> Option<Path<M>> {
    let (found, states) = walk(
        &model,
        |state| holds(&model, state) == reached,
        and,
        stop_at.is_some(),
    );
    let Some(path) = found else {
        assert!(
            states > 1,
            "{what} found nothing under {model:?} because it explored no state"
        );
        return None;
    };
    let test = std::thread::current();
    println!(
        "[{}] {what} {} under {model:?}:\n{}",
        test.name().unwrap_or("?"),
        if reached { "is reached" } else { "fails" },
        model.story(&path)
    );
    Some(path)
}

/// Whether any state of `model` satisfies `reached`.
pub(crate) fn reaches<M: Narrated>(model: M, reached: impl Fn(&M::State) -> bool) -> bool {
    let (found, states) = walk(&model, reached, |_| true, true);
    assert!(found.is_some() || states > 1, "the walk visited no state");
    found.is_some()
}

/// The checker's BFS on one thread, in its order: start states from last to first, each
/// state's successors in the order `actions` offers them, and a state seen before by its
/// fingerprint skipped. It returns the first path to a state that `found` matches and `and`
/// accepts, and how many distinct states it generated. Without `stop_at_first` it walks
/// every state even after a match.
///
/// A visitor on stateright's checker rebuilds every visited state's path from its start,
/// which made these walks hundreds of times slower than a check; this keeps one parent link
/// per state and rebuilds a path only for a state `found` matches.
fn walk<M: Narrated>(
    model: &M,
    found: impl Fn(&M::State) -> bool,
    and: impl Fn(&Path<M>) -> bool,
    stop_at_first: bool,
) -> (Option<Path<M>>, usize) {
    let fingerprint = |state: &M::State| {
        let mut hasher = DefaultHasher::new();
        state.hash(&mut hasher);
        hasher.finish()
    };
    let starts: Vec<M::State> = model
        .init_states()
        .into_iter()
        .filter(|state| model.within_boundary(state))
        .collect();
    let mut seen: HashSet<u64> = starts.iter().map(fingerprint).collect();
    let mut steps: Vec<(usize, Option<M::Action>)> =
        (0..starts.len()).map(|start| (start, None)).collect();
    let mut pending: VecDeque<(M::State, usize)> = starts.iter().cloned().zip(0..).collect();
    let mut first = None;
    let mut actions = Vec::new();
    while let Some((state, step)) = pending.pop_back() {
        if first.is_none() && found(&state) {
            let path = rebuild(model, &starts, &steps, step);
            if and(&path) {
                first = Some(path);
                if stop_at_first {
                    break;
                }
            }
        }
        model.actions(&state, &mut actions);
        for action in actions.drain(..) {
            let Some(next) = model.next_state(&state, action.clone()) else {
                continue;
            };
            if !model.within_boundary(&next) || !seen.insert(fingerprint(&next)) {
                continue;
            }
            steps.push((step, Some(action)));
            pending.push_front((next, steps.len() - 1));
        }
    }
    (first, seen.len())
}

/// The path `walk` took to the state of `step`, replayed from its start.
fn rebuild<M: Narrated>(
    model: &M,
    starts: &[M::State],
    steps: &[(usize, Option<M::Action>)],
    mut step: usize,
) -> Path<M> {
    let mut taken = Vec::new();
    let start = loop {
        match steps.get(step).expect("a step the walk recorded") {
            (parent, Some(action)) => {
                taken.push(action.clone());
                step = *parent;
            }
            (start, None) => break *start,
        }
    };
    let mut state = starts.get(start).expect("a start state").clone();
    let mut path = Vec::new();
    for action in taken.into_iter().rev() {
        let next = model
            .next_state(&state, action.clone())
            .expect("a step the walk took");
        path.push((state, Some(action)));
        state = next;
    }
    path.push((state, None));
    path
}

/// The state a path ends in.
pub(crate) fn last<S: Clone, A>(path: &[(S, Option<A>)]) -> S {
    path.last().expect("a path has a state").0.clone()
}

/// The last step taken was `branch`.
pub(crate) fn took<B: PartialEq>(taken: Option<B>, branch: B) -> bool {
    taken == Some(branch)
}

/// `action` was taken somewhere on `path`.
pub(crate) fn took_action<S, A: PartialEq>(path: &[(S, Option<A>)], action: A) -> bool {
    path.iter()
        .any(|(_, taken)| taken.as_ref() == Some(&action))
}

/// Steps `actions` from `start` under `model`, each one offered where it is taken, and
/// prints the path as a story under the test's name.
pub(crate) fn follow_from<M: Narrated>(
    model: M,
    start: M::State,
    actions: &[M::Action],
) -> Path<M> {
    assert!(model.init_states().contains(&start), "{start:?} is a start");
    let mut state = start;
    let mut path = Vec::new();
    for action in actions {
        let mut offered = Vec::new();
        model.actions(&state, &mut offered);
        assert!(offered.contains(action), "{action:?} is offered");
        let next = model
            .next_state(&state, action.clone())
            .expect("a next state");
        path.push((state, Some(action.clone())));
        state = next;
    }
    path.push((state, None));
    let test = std::thread::current();
    println!(
        "[{}] a schedule under {model:?}:\n{}",
        test.name().unwrap_or("?"),
        model.story(&path)
    );
    path
}

/// As `follow_from`, from the model's first start state.
pub(crate) fn follow<M: Narrated>(model: M, actions: &[M::Action]) -> Path<M> {
    let start = model
        .init_states()
        .into_iter()
        .next()
        .expect("a start state");
    follow_from(model, start, actions)
}
