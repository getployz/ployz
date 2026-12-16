//! One reader of one side of one owner's observation, through `ployz_decide::owner::read`
//! and `install`. Waypost's `watch_key` hands the reader the attached node's whole map, so
//! every delivery is a full reread and a lost last update is repaired by the next one. A
//! direct call to the owner returns the requested scan or refuses because it changed.
//!
//! The owner rescans twice at most, may be withdrawn, may replace its key once while
//! reusing its ID (a reset that leaves it unread), and reboots once. Links are replaced up
//! to three times, by a drop and reconnect or with the network up. The owner's call
//! handler goes up and down apart from the network. Two fetches can be out: the current
//! one and one it replaced, whose reply can land late. The reader learns its membership
//! record at once, and the map may lag indefinitely.
//!
//! Progress is checked from every reachable state: once the handler answers, the network
//! reconnects and the map is delivered, the reader converges without another owner edit.
//! Codec, hashing and Waypost's own gap detection are assumed, not proved.

use ployz_decide::owner::{Read, install, read};
use stateright::{Model, Property};

use crate::harness::{self, Narrated};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Key {
    Old,
    New,
}

/// The digest of a complete scan. `Empty` is the digest of a successful empty scan.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Digest {
    Empty,
    A,
    B,
}

/// The `G` the reader builds: the owner's ID is fixed, so the link and digest.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Gen {
    link: u8,
    digest: Digest,
}

/// The owner's row as the attached node shows it. `scan` is `None` when the owner could
/// not read, and always `None` without a link.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Entry {
    key: Key,
    link: Option<u8>,
    scan: Option<Digest>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Held {
    key: Key,
    link: u8,
    digest: Digest,
    complete: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Reply {
    Waiting,
    /// The owner rebooted with the call unanswered.
    Lost,
    Refused,
    /// Signed with `key`. `complete` is false when the stream was cut.
    Scan {
        key: Key,
        complete: bool,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Fetch {
    asked: Gen,
    link: u8,
    reply: Reply,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    key: Key,
    member: bool,
    scan: Option<Digest>,
    edits: u8,
    /// Per key, the digests the owner really produced, one bit per `Digest`.
    scanned: [u8; 2],
    handler: bool,
    link: Option<u8>,
    links: u8,
    rebooted: bool,
    auth: Option<Key>,
    map: Option<Entry>,
    held: Option<Held>,
    fresh: bool,
    /// The current fetch, then the one it replaced.
    fetches: [Option<Fetch>; 2],
    tried: Option<Gen>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Edit(Option<Digest>),
    Withdraw,
    Rekey,
    Reboot,
    Disconnect,
    Reconnect,
    Replace,
    HandlerDown,
    HandlerUp,
    Deliver,
    Answer(usize, bool),
    Receive(usize),
    Timeout(usize),
}

/// A broken control: a wrong input to the production decisions, or a reader that skips a
/// step around them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// An unread side is taken as an inspected empty scan.
    UnreadAsEmpty,
    /// A reply installs against the generation it asked for, not the live one.
    AcceptStale,
    /// A cut reply installs.
    AcceptPartial,
    /// A key replacement that reuses the owner's ID counts as the same binding.
    KeepAcrossReset,
    /// The generation leaves out the link, so a new link with the same digest is current.
    IgnoreLink,
    /// A failed fetch is not retried until the announcement changes.
    NoRetry,
}

#[derive(Clone, Copy, Debug, Default)]
struct WatchGap(Option<Fault>);

const MAX_LINKS: u8 = 3;
const MAX_EDITS: u8 = 2;

const AUTHORIZED: &str = "a held value is from the owner binding the reader authorizes";
const INSPECTED: &str = "a held digest is a scan the owner made, so unread is never empty";
const COMPLETE: &str = "a held value is a whole verified reply";
const FRESH: &str = "a current value is the live announcement, fetched over its link";
const RECOVERS: &str = "with the handler, network and watch progressing, the reader converges";

fn bit(digest: Digest) -> u8 {
    1 << digest as u8
}

const fn slot(key: Key) -> usize {
    key as usize
}

impl WatchGap {
    fn has(self, fault: Fault) -> bool {
        self.0 == Some(fault)
    }

    fn generation(self, link: u8, digest: Digest) -> Gen {
        Gen {
            link: if self.has(Fault::IgnoreLink) { 0 } else { link },
            digest,
        }
    }

    fn truth(s: &State) -> Option<Entry> {
        s.member.then_some(Entry {
            key: s.key,
            link: s.link,
            scan: s.link.and(s.scan),
        })
    }

    /// The live row, when it is the binding the reader authorizes.
    fn live(s: &State) -> Option<Entry> {
        s.map.filter(|e| Some(e.key) == s.auth && e.link.is_some())
    }

    fn announced(self, s: &State) -> Option<Gen> {
        let e = Self::live(s)?;
        Some(self.generation(e.link?, e.scan?))
    }

    /// The reader reads the map again and acts on the decision.
    fn settle(self, s: &mut State) {
        if self.has(Fault::UnreadAsEmpty)
            && let Some(Entry {
                key,
                link: Some(link),
                scan: None,
            }) = Self::live(s)
        {
            s.held = Some(Held {
                key,
                link,
                digest: Digest::Empty,
                complete: true,
            });
            s.fresh = true;
            return;
        }
        let announced = self.announced(s);
        loop {
            let held = s.held.map(|h| self.generation(h.link, h.digest));
            let same_binding = s.auth.is_some()
                && (self.has(Fault::KeepAcrossReset)
                    || s.held.is_none_or(|h| Some(h.key) == s.auth));
            s.fresh = false;
            match read(same_binding, announced.as_ref(), held.as_ref()) {
                Read::Current => s.fresh = true,
                Read::Stale => {}
                Read::Fetch => {
                    if let Some(asked) = announced {
                        self.send(s, asked);
                    }
                }
                Read::Drop => {
                    if s.held.take().is_some() {
                        continue;
                    }
                }
            }
            return;
        }
    }

    fn send(self, s: &mut State, asked: Gen) {
        if s.fetches[0].is_some_and(|f| f.asked == asked)
            || (self.has(Fault::NoRetry) && s.tried == Some(asked))
        {
            return;
        }
        let Some(Entry {
            link: Some(link), ..
        }) = s.map
        else {
            return;
        };
        if let Some(replaced) = s.fetches[0].take()
            && s.fetches[1].is_none()
        {
            s.fetches[1] = Some(replaced);
        }
        s.fetches[0] = Some(Fetch {
            asked,
            link,
            reply: Reply::Waiting,
        });
        if self.has(Fault::NoRetry) {
            s.tried = Some(asked);
        }
    }

    fn receive(self, s: &mut State, fetch: Fetch) {
        if let Reply::Scan { key, complete } = fetch.reply {
            let pinned = Some(key) == s.auth;
            let current = self.announced(s);
            let current = if self.has(Fault::AcceptStale) {
                Some(fetch.asked)
            } else {
                current
            };
            let verified = pinned && (complete || self.has(Fault::AcceptPartial));
            if install(&fetch.asked, current.as_ref(), verified) {
                s.held = Some(Held {
                    key,
                    link: fetch.link,
                    digest: fetch.asked.digest,
                    complete,
                });
                s.fresh = true;
                return;
            }
        }
        self.settle(s);
    }

    /// Steps only the progress the environment owes: the handler answers, the network
    /// reconnects, the map is delivered and replies land whole.
    fn heal(self, s: &State) -> State {
        use Action::*;
        let mut s = *s;
        for _ in 0..24 {
            let waiting =
                |slot: &Option<Fetch>| slot.is_some_and(|fetch| fetch.reply == Reply::Waiting);
            let step = if !s.handler {
                HandlerUp
            } else if s.member && s.link.is_none() {
                Reconnect
            } else if s.map != Self::truth(&s) {
                Deliver
            } else if let Some(i) = s
                .fetches
                .iter()
                .position(|slot| slot.is_some() && !waiting(slot))
            {
                Receive(i)
            } else if let Some(i) = s.fetches.iter().position(waiting) {
                Answer(i, true)
            } else {
                return s;
            };
            s = self.next_state(&s, step).expect("a healing step applies");
        }
        panic!("healing did not settle: {s:?}");
    }

    fn converged(self, s: &State) -> bool {
        let s = self.heal(s);
        if !s.member {
            return s.held.is_none() && !s.fresh;
        }
        match s.scan {
            Some(digest) => {
                s.fresh
                    && s.held
                        == Some(Held {
                            key: s.key,
                            link: s.link.expect("healing reconnects"),
                            digest,
                            complete: true,
                        })
            }
            None => !s.fresh && s.held.is_none_or(|h| h.key == s.key),
        }
    }
}

impl Model for WatchGap {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [Some(Digest::A), None]
            .map(|scan| State {
                key: Key::Old,
                member: true,
                scan,
                edits: 0,
                scanned: [scan.map_or(0, bit), 0],
                handler: true,
                link: Some(1),
                links: 1,
                rebooted: false,
                auth: Some(Key::Old),
                map: None,
                held: None,
                fresh: false,
                fetches: [None; 2],
                tried: None,
            })
            .into()
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        if s.member {
            if s.edits < MAX_EDITS {
                for scan in [None, Some(Digest::Empty), Some(Digest::A), Some(Digest::B)] {
                    if scan != s.scan {
                        actions.push(Edit(scan));
                    }
                }
            }
            actions.push(Withdraw);
            if s.key == Key::Old {
                actions.push(Rekey);
            }
            if !s.rebooted {
                actions.push(Reboot);
            }
            if s.links < MAX_LINKS {
                actions.push(if s.link.is_some() { Replace } else { Reconnect });
            }
        }
        if s.link.is_some() {
            actions.push(Disconnect);
        }
        actions.push(if s.handler { HandlerDown } else { HandlerUp });
        if s.map != Self::truth(s) {
            actions.push(Deliver);
        }
        for (i, fetch) in s.fetches.iter().enumerate() {
            let Some(fetch) = fetch else { continue };
            if fetch.reply == Reply::Waiting {
                if s.handler && s.link.is_some() {
                    actions.push(Answer(i, true));
                    if s.scan == Some(fetch.asked.digest) {
                        actions.push(Answer(i, false));
                    }
                }
            } else {
                actions.push(Receive(i));
            }
            if matches!(fetch.reply, Reply::Waiting | Reply::Lost) {
                actions.push(Timeout(i));
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut s = *state;
        match action {
            Edit(scan) => {
                s.scan = scan;
                s.edits += 1;
                if let Some(digest) = scan {
                    *s.scanned.get_mut(slot(s.key))? |= bit(digest);
                }
            }
            Withdraw => {
                s.member = false;
                s.link = None;
                s.auth = None;
                self.settle(&mut s);
            }
            Rekey => {
                s.key = Key::New;
                s.scan = None;
                s.link = None;
                s.auth = Some(Key::New);
                self.settle(&mut s);
            }
            Reboot => {
                s.rebooted = true;
                s.link = None;
                for fetch in s.fetches.iter_mut().flatten() {
                    if fetch.reply == Reply::Waiting {
                        fetch.reply = Reply::Lost;
                    }
                }
            }
            Disconnect => s.link = None,
            Reconnect | Replace => {
                s.links += 1;
                s.link = Some(s.links);
            }
            HandlerDown => s.handler = false,
            HandlerUp => s.handler = true,
            Deliver => {
                s.map = Self::truth(&s);
                self.settle(&mut s);
            }
            Answer(i, complete) => {
                let fetch = s.fetches.get_mut(i)?.as_mut()?;
                fetch.reply = if s.scan == Some(fetch.asked.digest) {
                    Reply::Scan {
                        key: s.key,
                        complete,
                    }
                } else {
                    Reply::Refused
                };
            }
            Receive(i) => {
                let fetch = s.fetches.get_mut(i)?.take()?;
                self.receive(&mut s, fetch);
            }
            Timeout(i) => {
                *s.fetches.get_mut(i)? = None;
                self.settle(&mut s);
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(AUTHORIZED, |_, s: &State| {
                s.held.is_none_or(|h| s.auth == Some(h.key))
            }),
            Property::always(INSPECTED, |_, s: &State| {
                s.held.is_none_or(|h| {
                    s.scanned
                        .get(slot(h.key))
                        .is_some_and(|bits| bits & bit(h.digest) != 0)
                })
            }),
            Property::always(COMPLETE, |_, s: &State| s.held.is_none_or(|h| h.complete)),
            Property::always(FRESH, |_, s: &State| {
                !s.fresh
                    || s.held
                        .zip(WatchGap::live(s))
                        .is_some_and(|(h, e)| e.link == Some(h.link) && e.scan == Some(h.digest))
            }),
            Property::always(RECOVERS, |m: &WatchGap, s: &State| m.converged(s)),
        ]
    }
}

impl Narrated for WatchGap {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .map(|(s, a)| {
                format!(
                    "owner {:?}/{:?} scan {:?} link {:?} handler {} | map {:?} held {:?} fresh {} fetches {:?} -> {a:?}",
                    s.key, s.member, s.scan, s.link, s.handler, s.map, s.held, s.fresh, s.fetches
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn run(scan: Option<Digest>, actions: &[Action]) -> harness::Path<WatchGap> {
    let start = WatchGap::default()
        .init_states()
        .into_iter()
        .find(|s| s.scan == scan)
        .expect("a start state");
    harness::follow_from(WatchGap::default(), start, actions)
}

/// What the reader holds after the first `steps` actions of `path`.
fn after(path: &harness::Path<WatchGap>, steps: usize) -> (Option<Held>, bool) {
    let (s, _) = path.get(steps).expect("a step on the path");
    (s.held, s.fresh)
}

fn held(key: Key, link: u8, digest: Digest) -> Option<Held> {
    Some(Held {
        key,
        link,
        digest,
        complete: true,
    })
}

#[test]
fn the_reader_is_safe_and_converges_everywhere() {
    use stateright::Checker;
    let checker = harness::check(WatchGap::default());
    println!(
        "watch_gap: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
}

#[test]
fn broken_controls_have_shortest_counterexamples() {
    use Fault::*;
    for (fault, property) in [
        (UnreadAsEmpty, INSPECTED),
        (AcceptStale, FRESH),
        (AcceptPartial, COMPLETE),
        (KeepAcrossReset, AUTHORIZED),
        (IgnoreLink, FRESH),
        (NoRetry, RECOVERS),
    ] {
        let path = harness::breaks(WatchGap(Some(fault)), property);
        println!("{fault:?} breaks {property:?} in {} steps", path.len() - 1);
    }
}

#[test]
fn a_late_reply_from_a_replaced_link_is_refused() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Replace,
            Deliver,
            Answer(1, true),
            Receive(1),
            Answer(0, true),
            Receive(0),
        ],
    );
    assert_eq!(after(&path, 5), (None, false));
    assert_eq!(after(&path, 7), (held(Key::Old, 2, Digest::A), true));
}

#[test]
fn a_lost_update_is_repaired_by_the_next_whole_map() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Answer(0, true),
            Receive(0),
            Edit(Some(Digest::B)),
            Deliver,
            Answer(0, true),
            Receive(0),
        ],
    );
    assert_eq!(
        after(&path, 4),
        (held(Key::Old, 1, Digest::A), true),
        "the lag"
    );
    assert_eq!(after(&path, 5), (held(Key::Old, 1, Digest::A), false));
    assert_eq!(after(&path, 7), (held(Key::Old, 1, Digest::B), true));
}

#[test]
fn withdrawal_drops_the_value_and_refuses_the_reply_in_flight() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Answer(0, true),
            Receive(0),
            Edit(Some(Digest::B)),
            Deliver,
            Answer(0, true),
            Withdraw,
            Receive(0),
        ],
    );
    assert_eq!(after(&path, 7), (None, false));
    assert_eq!(after(&path, 8), (None, false));
}

#[test]
fn a_reset_owner_reusing_its_id_starts_from_nothing() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Answer(0, true),
            Receive(0),
            Rekey,
            Reconnect,
            Deliver,
            Edit(Some(Digest::A)),
            Deliver,
            Answer(0, true),
            Receive(0),
        ],
    );
    assert_eq!(
        after(&path, 4),
        (None, false),
        "no stale value from the old key"
    );
    assert_eq!(after(&path, 6), (None, false));
    assert_eq!(after(&path, 10), (held(Key::New, 2, Digest::A), true));
}

#[test]
fn a_reboot_with_the_same_digest_is_fetched_again() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Answer(0, true),
            Receive(0),
            Reboot,
            Deliver,
            Reconnect,
            Deliver,
            Answer(0, true),
            Receive(0),
        ],
    );
    let stale = (held(Key::Old, 1, Digest::A), false);
    assert_eq!(after(&path, 5), stale, "kept, stale, while unlinked");
    assert_eq!(
        after(&path, 7),
        stale,
        "same digest on a new link is not current"
    );
    assert_eq!(after(&path, 9), (held(Key::Old, 2, Digest::A), true));
}

#[test]
fn unread_keeps_the_stale_value_and_an_empty_scan_replaces_it() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            Answer(0, true),
            Receive(0),
            Edit(None),
            Deliver,
            Edit(Some(Digest::Empty)),
            Deliver,
            Answer(0, true),
            Receive(0),
        ],
    );
    assert_eq!(after(&path, 5), (held(Key::Old, 1, Digest::A), false));
    assert_eq!(after(&path, 9), (held(Key::Old, 1, Digest::Empty), true));
}

#[test]
fn an_owner_that_never_read_shows_nothing() {
    let path = run(None, &[Action::Deliver]);
    let s = harness::last(&path);
    assert_eq!((s.held, s.fresh, s.fetches), (None, false, [None; 2]));
}

#[test]
fn network_progress_alone_never_makes_a_value_current() {
    use Action::*;
    let path = run(
        Some(Digest::A),
        &[
            Deliver,
            HandlerDown,
            Timeout(0),
            Replace,
            Deliver,
            HandlerUp,
            Answer(0, true),
            Receive(0),
        ],
    );
    let (s, _) = path.get(5).expect("the replacement was delivered");
    assert!(WatchGap::live(s).is_some_and(|e| e.scan == Some(Digest::A)));
    assert_eq!(after(&path, 5), (None, false));
    assert_eq!(after(&path, 8), (held(Key::Old, 2, Digest::A), true));
}

#[test]
fn a_cut_reply_is_fetched_again() {
    use Action::*;
    let path = run(Some(Digest::A), &[Deliver, Answer(0, false), Receive(0)]);
    let s = harness::last(&path);
    assert_eq!(
        (s.held, s.fetches[0].map(|f| f.reply)),
        (None, Some(Reply::Waiting))
    );
}
